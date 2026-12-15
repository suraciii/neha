# Optional SaaS egress hardening

This directory is a Kustomize component that narrows regular `neha-workers`
egress to DNS, the in-cluster Gateway, and one operator-provided Egress Proxy.
Archive and restore transfer Jobs are not selected by the component and keep
their own DNS and direct object-store TCP 443 allowance. It is not part of the
default `cluster` or `cluster-single` render.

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
- Ships no proxy or NAT gateway. Provide one, or replace the peer in
  `worker-egress-proxy-policy.yaml` with the gateway's specific `ipBlock` while
  keeping TCP 3128. An `ipBlock` peer is accepted only as the Egress Proxy hop
  on TCP 3128; catch-all ranges (`0.0.0.0/0`, `::/0`) and every other
  `ipBlock` egress are rejected by the audit.

## Apply it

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

Revert by removing the `components:` entry and re-applying the Cluster overlay;
the public egress policies come back with it.

## Egress Proxy requirements

A NetworkPolicy is L3/L4 only, so the proxy or NAT gateway enforces the
anti-abuse policy:

- Block SMTP submission ports TCP 25, 465, and 587.
- Apply per-tenant connection-count and bandwidth limits.
- Use egress IP addresses distinct from the business main site, and isolate
  tenants from each other at the proxy.
- Log the Worker identity (the `neha.computer` Pod label) with each connection
  so abuse traces back to one tenant.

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
