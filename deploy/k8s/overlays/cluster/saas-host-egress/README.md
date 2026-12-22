# Optional SaaS Host egress

This Kustomize component lets `neha-host` reach public HTTPS for OAuth
discovery and callbacks, model previews, and HTTPS mail gateways. The default
Cluster NetworkPolicies give the Host only DNS, PostgreSQL, the Gateway, and
Space Pods, so those internet calls time out until egress is configured.

The component is **not** part of the default `cluster` or `cluster-single`
render. It selects only Pods labeled `app.kubernetes.io/name: neha-host` in
`neha-system` and adds TCP 443 to public IPv4 and IPv6 destinations. Both
catch-all `ipBlock` peers exclude private, loopback, link-local, CGNAT,
metadata, documentation, benchmarking, multicast, reserved, IPv4-mapped,
NAT64, and transition ranges. It does not widen Worker, Gateway, or Space
egress, and it does not replace the existing DNS, PostgreSQL, Gateway, or Space
allowances.

The NAT64 exclusion covers only the well-known prefix (`64:ff9b::/96`) and the
RFC 8215 local-use prefix (`64:ff9b:1::/48`); an IPv6-only cluster that uses a
network-specific NAT64 prefix (RFC 6052 Section 2.2) cannot exclude it here and
must handle that in the deployment's own policy.

## Enable

Compose the component with the Cluster overlay in a deployment-owned
kustomization:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - deploy/k8s/overlays/cluster
components:
  - deploy/k8s/overlays/cluster/saas-host-egress
```

Apply that kustomization rather than the component directory on its own. The
same composition works with `../cluster-single` when the Host needs public
HTTPS there.

For a provider with stable public address ranges, narrow the matching
`ipBlock` to those ranges. For a trusted private provider, keep this component
for public HTTPS and add a separate policy naming only that private endpoint;
do not remove the public peer's exclusions.

## Optional SMTP relay

SMTP is disabled by default. If `NEHA_SMTP_URL` uses implicit TLS on TCP 465 or
STARTTLS on TCP 587, add the following example to the same deployment-owned
kustomization as a resource, alongside the Cluster overlay and this component.
In the deployment-owned copy, narrow the catch-all peers to the relay's stable
public ranges before enabling it. The example intentionally opens no TCP 25 and
is not part of this component's default render.

```yaml
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: allow-host-smtp
  namespace: neha-system
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: neha-host
  policyTypes: ["Egress"]
  egress:
    - to:
        - ipBlock:
            cidr: 0.0.0.0/0
            except:
              - 0.0.0.0/8
              - 10.0.0.0/8
              - 100.64.0.0/10
              - 127.0.0.0/8
              - 168.63.129.16/32
              - 169.254.0.0/16
              - 172.16.0.0/12
              - 192.0.0.0/24
              - 192.0.2.0/24
              - 192.88.99.0/24
              - 192.168.0.0/16
              - 198.18.0.0/15
              - 198.51.100.0/24
              - 203.0.113.0/24
              - 224.0.0.0/4
              - 240.0.0.0/4
      ports:
        - protocol: TCP
          port: 465
        - protocol: TCP
          port: 587
    - to:
        - ipBlock:
            cidr: ::/0
            except:
              - ::/128
              - ::1/128
              - ::/96
              - ::ffff:0:0/96
              - 64:ff9b::/96
              - 64:ff9b:1::/48
              - 100::/64
              - 2001::/23
              - 2001:db8::/32
              - 2002::/16
              - 3fff::/20
              - 5f00::/16
              - fc00::/7
              - fe80::/10
              - fec0::/10
              - fd00:ec2::254/128
              - ff00::/8
      ports:
        - protocol: TCP
          port: 465
        - protocol: TCP
          port: 587
```

## Roll back and operate

Remove the `components:` entry (and the optional SMTP resource) and re-apply
the deployment-owned kustomization to restore the default deny-by-default Host
egress. Do this before removing mail or OAuth configuration that still needs
the network path.

Public HTTPS is required for OAuth, model previews, and HTTPS mail gateways, but
it also lets a compromised Host contact arbitrary internet services. SMTP adds
abuse and reputation risk: use an authenticated relay, restrict its CIDRs, rate-limit
mail, and keep TCP 25 closed. NetworkPolicy is L3/L4 only; it cannot inspect
HTTPS, enforce per-user quotas, or identify a mail recipient. Retain Host audit
logs and provider logs, alert on unusual mail volume and failed OAuth calls,
and review the rendered policies whenever the component or provider ranges
change. `deploy/k8s/tests/audit.py` validates the default opt-out boundary,
both address families and exclusion lists, the Host selector, TCP 443, and the
optional SMTP 465/587 example; its negative controls reject wildcard selectors,
private destinations, missing exclusions, wrong ports, and default inclusion.
