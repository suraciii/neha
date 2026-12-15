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
| [`edge-gateway/`](edge-gateway/README.md) | The Edge cluster that serves the public domain and runs the Host | Maps remote pool `pool-b` in `NEHA_COMPUTE_POOL_GATEWAYS`, keeps this cluster's Pod CIDR trusted, lets the Host assign new Spaces to `pool-b`, and adds the Gateway egress NetworkPolicy to the remote L4 endpoint on TCP 443 |
| [`pool-gateway/`](pool-gateway/README.md) | A remote pure compute cluster with no Host | Sets `NEHA_GATEWAY_POOL_ONLY=1` and `NEHA_LOCAL_COMPUTE_POOLS=pool-b`, clears `NEHA_GATEWAY_ROOT_UPSTREAMS`, removes the Host and public Ingress, sets the Space Pods to `pool-b`, trusts both this pool's Pod CIDR and the Edge source network, and admits only the Edge source network to the Gateway on TCP 7337 |

Neither component ships a tunnel, NLB, or PrivateLink. They ship the
deployment configuration and the NetworkPolicies; provide the L4 endpoint and
the network route yourself. The Gateway speaks plain HTTP on port 7337: the
L4 endpoint terminates TLS on port 443 and forwards decrypted HTTP to the
Pool Gateway Service on 7337.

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
`NEHA_GATEWAY_SINGLE_SPACE_ADDRESS` on the pool Gateway. The Edge cluster must
also use a MultiSpace / Subdomain deployment to assign Spaces to a remote pool:
a SingleOrigin deployment fixes its only Space to `default` and rejects a
non-default `NEHA_COMPUTE_POOL`, so a `cluster-single` Edge cannot allocate to
`pool-b` through this component.

## Replace before applying

| Setting | Example | Requirement |
| --- | --- | --- |
| Remote pool name | `pool-b` | Matches `[a-z0-9][a-z0-9-]{0,31}`; the same name appears in the Edge Host `NEHA_COMPUTE_POOLS`, the Edge Gateway `NEHA_COMPUTE_POOL_GATEWAYS`, and the Pool Space `NEHA_COMPUTE_POOL` |
| Remote pool endpoint | `https://pool-b.neha.example.com` | L4 endpoint on TCP 443 (NLB, PrivateLink, or VPC private address) that terminates TLS and forwards decrypted HTTP to the Pool Gateway Service on TCP 7337. The Gateway itself listens on plain HTTP 7337 and does not terminate TLS; never point the `https://` URL directly at a ClusterIP or Pod on 7337. The endpoint must pass any `<space>.<domain>` `Host` header unchanged; do not use an L7 ingress that requires SNI == Host |
| Endpoint address | `203.0.113.10/32` in `edge-egress-policy.yaml` | The IP or CIDR of that L4 endpoint; Edge Gateway egress allows only this destination on TCP 443 |
| Edge source network | `198.51.100.0/24` | The source network the Pool Gateway sees for Edge Gateway traffic (Edge egress NAT range, VPC peering range, or the L4 endpoint's source when it re-originates TCP). This CIDR appears in `pool-ingress-policy.yaml` and in `NEHA_GATEWAY_TRUSTED_PROXIES`, which also carries the pool cluster Pod CIDR |
| Edge cluster Pod CIDR | `10.42.0.0/16` | The Edge Gateway keeps this cluster's Pod CIDR in `NEHA_GATEWAY_TRUSTED_PROXIES` so local Host and Space Pods can call `/internal/*` and send forwarded headers |
| Pool cluster Pod CIDR | `10.244.0.0/16` | The Pool Gateway must also trust this cluster's Pod CIDR, because its local Space Pods call `/internal/*` for wake, handoff, and control. Pod CIDRs across the two clusters may overlap; this is a local trust entry, not a cross-cluster route |
| Edge Host pools | `NEHA_COMPUTE_POOLS=default,pool-b` | Every non-local pool must have a Gateway mapping, and the Host's `NEHA_LOCAL_COMPUTE_POOLS` stays `default` so the Host never dials across the cluster |
| Gateway secret | `neha-gateway-secret` | Both Gateways share the same HMAC secret, database, and domain; Edge re-signs forwarded requests for the Pool Gateway |
| Database, S3, domain, images | Cluster overlay placeholders | Both clusters share PostgreSQL; configure each cluster's object store, domain, and image tags as for the Cluster overlay |

Each Gateway trusts its own cluster's Pod CIDR. The Pool Gateway trusts both its
own Pod CIDR and the Edge source network: local Space Pods call `/internal/*`
through the local Pool Gateway for wake, handoff, and control, while the Edge
source network is what makes forwarded `X-Forwarded-For`/`X-Forwarded-Proto`
and Edge-side `/internal/*` trustworthy. Add no public or unrelated range. The
clusters' Pod CIDRs may overlap because each Gateway loads `cluster_nodes` only
for its `NEHA_LOCAL_COMPUTE_POOLS` and forwards a remote pool by configured URL,
not by a remote Pod address; do not add the remote cluster's Pod CIDR to the
Edge Gateway's trusted list.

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
pool. The `NEHA_GATEWAY_TRUSTED_PROXIES` list is not the same as the ingress
policy: it must include both the local Pod CIDR and the Edge source network,
while `allow-pool-gateway-from-edge` admits only the Edge source network on
TCP 7337 because the in-cluster rules already admit the local Pods.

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
`cluster_nodes_compute_pool`). Then use this order:

1. expand Job;
2. Pool Gateway;
3. Edge Gateway;
4. remote pool Space Pods (and their local Supervisor);
5. contract Job;
6. Host with the non-default pool in `NEHA_COMPUTE_POOLS`.

The order matters. The Pool Gateway must be reachable before the Edge Gateway
forwards to it. The Edge Gateway must be upgraded before any remote-pool Space
Pod registers in `cluster_nodes`: an N-1 Gateway reads every `cluster_nodes`
row without a compute-pool filter, so a cold Space's wake could select a remote
Pod with an unreachable cross-cluster address, or with overlapping Pod CIDRs
could dial a different pool's Pod at the same IP. If you cannot keep the
remote Space Deployment scaled down until the Edge Gateway is ready, upgrade
the Edge Gateway first and scale the remote pool up only afterwards.

The contract Job refuses while any N-1 Cluster or Space Pod still heartbeats.
After the old Pods exit, finish the contract (Space 46/46 and Host 15/15) and
only then add the non-default pool to `NEHA_COMPUTE_POOLS`. The Host itself
refuses to create a non-default-pool Space with `503 Unavailable` while any
active old `cluster_nodes` entry (a previous release's Cluster/Space Pod)
remains, or while Space/Host are not contracted to Space 46/46 (minimum reader
46) and Host 15/15 (minimum reader 15), rather than silently falling back to
`default`; an older Space binary has no pool guard. The user sees a generic
unavailable message and the Host logs the detailed reason; complete the
contract after the old Pods exit and before adding the pool. A Space
assigned to `pool-b` without a reachable Pool Gateway answers `503` instead of
falling back to a local Pod.

For rollback, remove the remote pool from the Edge Host `NEHA_COMPUTE_POOLS`
first so no new Space lands there, restore the Edge Gateway map and egress
policy, and only then scale down the remote pool.
