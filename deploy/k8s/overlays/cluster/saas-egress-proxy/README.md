# Optional SaaS egress hardening

This directory is a Kustomize component for **Option A (explicit HTTP/HTTPS
proxy)**. It narrows regular `neha-workers` egress to DNS, the in-cluster
Gateway, and one operator-provided Egress Proxy on TCP 3128, while the
`neha-supervisor` Deployment sets `NEHA_WORKER_EGRESS_PROXY` (and optional
`NEHA_WORKER_NO_PROXY`) so Worker Pods use that proxy. Archive and restore
transfer Jobs are not selected by the component and keep their own DNS and
direct object-store TCP 443 allowance. It is not part of the default `cluster`
or `cluster-single` render.

## What it changes

- Deletes the base `allow-public-ipv4` and `allow-public-ipv6` policies, so a
  regular Worker cannot open a direct connection to the internet. Transfer Jobs
  (`neha.worker=1`, `neha.role=transfer`) are not selected by those policies and
  keep `allow-transfer-https-ipv4`, `allow-transfer-https-ipv6`, and the
  deployment's `allow-cluster-transfer-object-store` endpoint rule.
- Adds `allow-egress-proxy` in `neha-workers`, which admits TCP 3128 to a Pod
  labelled `app.kubernetes.io/name=neha-egress-proxy` in the `neha-egress`
  namespace to regular Workers only. The base `allow-dns` (TCP/UDP 53) and
  `allow-space` (Gateway TCP 7337) policies stay in place for regular Workers.
  Transfer Jobs get DNS and TCP 443 only, never the Gateway or the proxy.
- Ships no proxy or NAT gateway: provide an explicit HTTP/HTTPS proxy for
  Option A. Point the peer in `worker-egress-proxy-policy.yaml` at a proxy Pod
  selector, or at a specific `ipBlock` for a proxy VM or load balancer on TCP
  3128. Catch-all ranges (`0.0.0.0/0`, `::/0`) and every other `ipBlock` egress
  are rejected by the audit.

## Option A: explicit HTTP/HTTPS proxy

Compose the component with the Cluster overlay in the deployment-owned
kustomization:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - deploy/k8s/overlays/cluster
components:
  - deploy/k8s/overlays/cluster/saas-egress-proxy
```

```bash
kubectl apply -k <deployment-overlay>
```

Then set `NEHA_WORKER_EGRESS_PROXY` on the `neha-supervisor` Deployment to the
proxy's `http://` or `https://` URL, for example
`http://neha-egress.neha-egress.svc.cluster.local:3128`, and optionally set
`NEHA_WORKER_NO_PROXY` to a comma-separated bypass list. Both settings ship with
an empty default, which leaves Worker proxy injection off. The Supervisor
injects `HTTP_PROXY`, `HTTPS_PROXY`, `http_proxy`, `https_proxy`, `NO_PROXY`,
and `no_proxy` into regular Worker Pods and nowhere else: the shell, managed
processes, and Chromium in the Worker container use the proxy. Transfer Jobs
never receive the proxy environment and keep their direct TCP 443 object-store
path.

The Supervisor validates the proxy URL: it must be an `http://` or `https://`
URL with a valid host and optional port. Userinfo (`user:pass@host`) is
forbidden so credentials are never stored in plaintext in the Pod spec, as are
a query, a fragment, and a non-root path. `NEHA_WORKER_NO_PROXY` is a
comma-separated bypass list without whitespace or control characters; empty
items are ignored. The injected `NO_PROXY`/`no_proxy` always includes
`localhost`, `127.0.0.1`, `::1`, and the Gateway host, plus the
`NEHA_WORKER_NO_PROXY` entries.

A NetworkPolicy is L3/L4 only, so in Option A the Egress Proxy enforces the
anti-abuse policy:

- Block SMTP submission ports TCP 25, 465, and 587.
- Apply per-tenant connection-count and bandwidth limits.
- Use egress IP addresses distinct from the business main site, and isolate
  tenants from each other at the proxy.
- Log the Worker identity (the `neha.computer` Pod label) with each connection
  so abuse traces back to one tenant.

Revert by removing the `components:` entry, clearing
`NEHA_WORKER_EGRESS_PROXY`, and re-applying the Cluster overlay; the public
egress policies come back with it.

## Option B: transparent L3 NAT or CNI egress gateway

Option B (transparent L3 NAT or CNI egress gateway) does not enable the TCP
3128 policy and does not use this component. Do not set
`NEHA_WORKER_EGRESS_PROXY` for this design. Keep the default Cluster overlay's
public egress allowances (or your CNI's equivalent) and enforce the anti-abuse
policy in the CNI or NAT layer: block SMTP submission ports TCP 25, 465, and
587, apply per-tenant connection-count and bandwidth limits, bind egress IP
addresses distinct from the business main site, and log the `neha.computer`
Pod label. For Option A an external proxy VM or load balancer may be named
with its specific `ipBlock` on TCP 3128; do not point that peer at a
transparent NAT gateway.

## Admin and audit

`deploy/k8s/tests/audit.py` renders this component and validates every
`neha-workers` egress rule fail-closed against the fixed allowlists. Regular
Workers get DNS 53, Gateway TCP 7337, and the Egress Proxy on TCP 3128 (a proxy
Pod selector, or a specific `ipBlock` on TCP 3128). Transfer Jobs get DNS and
TCP 443 only, with private, loopback, unspecified, IPv4-mapped, and NAT64 ranges
excluded or a specific endpoint ipBlock. An
empty or omitted `to`, an empty or omitted `ports` list, a wildcard selector, a
non-TCP protocol other than DNS, a port range or `endPort`, any other port
(including SMTP 25/465/587), and any other destination are rejected. It also
checks that `neha-system` ingress rules, including `allow-workers` and its
`neha.role` exclusion, are not widened, and that hardening leaves transfer Jobs
their TCP 443 object-store path and denies them the Gateway on TCP 7337.
