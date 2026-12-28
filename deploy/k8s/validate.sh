#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
kubectl_bin=${KUBECTL:-kubectl}
kubeconform_bin=${KUBECONFORM:-kubeconform}
python_bin=${PYTHON:-python3}

command -v "$kubectl_bin" >/dev/null || {
  echo "kubectl is required (set KUBECTL to its path)" >&2
  exit 1
}
command -v "$python_bin" >/dev/null || {
  echo "python3 with PyYAML is required (set PYTHON to its path)" >&2
  exit 1
}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

for overlay in kind production cluster cluster-single; do
  echo "==> render $overlay"
  "$kubectl_bin" kustomize "$root/overlays/$overlay" > "$tmp/$overlay.yaml"

  if "$kubectl_bin" get --raw=/readyz --request-timeout=5s >/dev/null 2>&1; then
    echo "==> kubectl apply --dry-run=client $overlay"
    "$kubectl_bin" apply --dry-run=client --validate=false -f "$tmp/$overlay.yaml"
  else
    echo "==> no reachable cluster; kubectl client dry-run skipped for $overlay"
  fi

  if command -v "$kubeconform_bin" >/dev/null; then
    echo "==> kubeconform -strict $overlay"
    "$kubeconform_bin" -strict -summary -kubernetes-version 1.33.0 \
      -schema-location default \
      -schema-location 'https://raw.githubusercontent.com/datreeio/CRDs-catalog/a156431e79b70bc42c4a280a90abc1d5f1045e69/cert-manager.io/{{.ResourceKind}}_v1.json' \
      "$tmp/$overlay.yaml"
  else
    echo "==> kubeconform not found; strict schema validation skipped"
  fi
done

echo "==> render saas-addons"
"$kubectl_bin" kustomize "$root/overlays/cluster/saas-addons" > "$tmp/saas-addons.yaml"
if command -v "$kubeconform_bin" >/dev/null; then
  echo "==> kubeconform -strict saas-addons"
  "$kubeconform_bin" -strict -summary -kubernetes-version 1.33.0 \
    -schema-location default "$tmp/saas-addons.yaml"
else
  echo "==> kubeconform not found; strict schema validation skipped"
fi

for variant in https https-smtp; do
  wrapper="$tmp/saas-host-egress-$variant"
  mkdir -p "$wrapper"
  "$python_bin" - "$root/overlays/cluster" \
    "$root/overlays/cluster/saas-host-egress" \
    "$root/overlays/cluster/saas-host-egress/README.md" "$wrapper" "$variant" <<'PY'
import os
import re
import sys
from pathlib import Path

import yaml

cluster, component, readme, wrapper, variant = sys.argv[1:]
assert variant in {"https", "https-smtp"}
resources = [os.path.relpath(cluster, wrapper)]
if variant == "https-smtp":
    text = Path(readme).read_text(encoding="utf-8")
    policies = []
    for block in re.findall(r"```yaml\s*\n(.*?)```", text, flags=re.DOTALL):
        policies.extend(
            document
            for document in yaml.safe_load_all(block)
            if document
            and document.get("kind") == "NetworkPolicy"
            and document.get("metadata", {}).get("name") == "allow-host-smtp"
        )
    assert len(policies) == 1, "expected one optional allow-host-smtp README example"
    Path(wrapper, "host-smtp-policy.yaml").write_text(
        yaml.safe_dump(policies[0]), encoding="utf-8"
    )
    resources.append("host-smtp-policy.yaml")
Path(wrapper, "kustomization.yaml").write_text(
    yaml.safe_dump(
        {
            "apiVersion": "kustomize.config.k8s.io/v1beta1",
            "kind": "Kustomization",
            "resources": resources,
            "components": [os.path.relpath(component, wrapper)],
        }
    ),
    encoding="utf-8",
)
PY
  echo "==> render saas-host-egress/$variant"
  "$kubectl_bin" kustomize --load-restrictor LoadRestrictionsNone "$wrapper" \
    > "$tmp/saas-host-egress-$variant.yaml"

  if "$kubectl_bin" get --raw=/readyz --request-timeout=5s >/dev/null 2>&1; then
    echo "==> kubectl apply --dry-run=client saas-host-egress/$variant"
    "$kubectl_bin" apply --dry-run=client --validate=false \
      -f "$tmp/saas-host-egress-$variant.yaml"
  else
    echo "==> no reachable cluster; kubectl client dry-run skipped for saas-host-egress/$variant"
  fi

  if command -v "$kubeconform_bin" >/dev/null; then
    echo "==> kubeconform -strict saas-host-egress/$variant"
    "$kubeconform_bin" -strict -summary -kubernetes-version 1.33.0 \
      -schema-location default \
      -schema-location 'https://raw.githubusercontent.com/datreeio/CRDs-catalog/a156431e79b70bc42c4a280a90abc1d5f1045e69/cert-manager.io/{{.ResourceKind}}_v1.json' \
      "$tmp/saas-host-egress-$variant.yaml"
  else
    echo "==> kubeconform not found; strict schema validation skipped"
  fi
done

for component in edge-gateway pool-gateway; do
  wrapper="$tmp/compute-pools-$component"
  mkdir -p "$wrapper"
  "$python_bin" - "$root/overlays/cluster" \
    "$root/overlays/cluster/saas-compute-pools/$component" "$wrapper" <<'PY'
import os
import sys
from pathlib import Path

import yaml

cluster, component, wrapper = sys.argv[1:]
Path(wrapper, "kustomization.yaml").write_text(
    yaml.safe_dump(
        {
            "apiVersion": "kustomize.config.k8s.io/v1beta1",
            "kind": "Kustomization",
            "resources": [os.path.relpath(cluster, wrapper)],
            "components": [os.path.relpath(component, wrapper)],
        }
    ),
    encoding="utf-8",
)
PY
  echo "==> render saas-compute-pools/$component"
  "$kubectl_bin" kustomize --load-restrictor LoadRestrictionsNone "$wrapper" \
    > "$tmp/compute-pools-$component.yaml"

  if "$kubectl_bin" get --raw=/readyz --request-timeout=5s >/dev/null 2>&1; then
    echo "==> kubectl apply --dry-run=client saas-compute-pools/$component"
    "$kubectl_bin" apply --dry-run=client --validate=false \
      -f "$tmp/compute-pools-$component.yaml"
  else
    echo "==> no reachable cluster; kubectl client dry-run skipped for saas-compute-pools/$component"
  fi

  if command -v "$kubeconform_bin" >/dev/null; then
    echo "==> kubeconform -strict saas-compute-pools/$component"
    "$kubeconform_bin" -strict -summary -kubernetes-version 1.33.0 \
      -schema-location default \
      -schema-location 'https://raw.githubusercontent.com/datreeio/CRDs-catalog/a156431e79b70bc42c4a280a90abc1d5f1045e69/cert-manager.io/{{.ResourceKind}}_v1.json' \
      "$tmp/compute-pools-$component.yaml"
  else
    echo "==> kubeconform not found; strict schema validation skipped"
  fi
done

for manifest in "$root/overlays/cluster/jobs/expand/job.yaml" "$root/overlays/cluster/jobs/contract/job.yaml"; do
  "$python_bin" - "$manifest" <<'PY'
import sys
import yaml

with open(sys.argv[1], encoding="utf-8") as stream:
    documents = [document for document in yaml.safe_load_all(stream) if document]
assert len(documents) == 1 and documents[0]["kind"] == "Job"
assert documents[0]["spec"]["template"]["spec"]["automountServiceAccountToken"] is False
PY
  if command -v "$kubeconform_bin" >/dev/null; then
    "$kubeconform_bin" -strict -summary -kubernetes-version 1.33.0 \
      -schema-location default "$manifest"
  fi
done

"$kubectl_bin" kustomize "$root/overlays/cluster/jobs/expand" > "$tmp/cluster-expand.yaml"
"$kubectl_bin" kustomize "$root/overlays/cluster/jobs/contract" > "$tmp/cluster-contract.yaml"

"$python_bin" - "$tmp/kind.yaml" "$tmp/production.yaml" "$tmp/cluster.yaml" "$tmp/cluster-single.yaml" "$tmp/cluster-expand.yaml" "$tmp/cluster-contract.yaml" "$tmp/saas-addons.yaml" "$tmp/compute-pools-edge-gateway.yaml" "$tmp/compute-pools-pool-gateway.yaml" "$tmp/saas-host-egress-https.yaml" "$tmp/saas-host-egress-https-smtp.yaml" <<'PY'
import sys

import yaml


def load(path):
    with open(path, encoding="utf-8") as stream:
        return [document for document in yaml.safe_load_all(stream) if document]


def one(documents, kind, name, namespace=None):
    matches = [
        document
        for document in documents
        if document["kind"] == kind
        and document["metadata"]["name"] == name
        and (namespace is None or document["metadata"].get("namespace") == namespace)
    ]
    assert len(matches) == 1, f"expected one {kind}/{name}, found {len(matches)}"
    return matches[0]


def env(container):
    return {entry["name"]: entry.get("value") for entry in container.get("env", [])}


worker_regular = {
    "matchLabels": {"neha.worker": "1"},
    "matchExpressions": [
        {"key": "neha.role", "operator": "NotIn", "values": ["transfer"]}
    ],
}
worker_transfer = {
    "matchLabels": {"neha.worker": "1"},
    "matchExpressions": [
        {"key": "neha.role", "operator": "In", "values": ["transfer"]}
    ],
}
transfer_ports = [{"protocol": "TCP", "port": 443}]


def assert_worker_policies(documents):
    for name in ("allow-dns", "allow-space", "allow-public-ipv4", "allow-public-ipv6"):
        policy = one(documents, "NetworkPolicy", name, "neha-workers")
        assert policy["spec"]["podSelector"] == worker_regular, (name, policy["spec"]["podSelector"])
    dns = one(documents, "NetworkPolicy", "allow-transfer-dns", "neha-workers")
    assert dns["spec"]["podSelector"] == worker_transfer
    assert {port["port"] for port in dns["spec"]["egress"][0]["ports"]} == {53}
    for name, cidr, excluded in (
        (
            "allow-transfer-https-ipv4",
            "0.0.0.0/0",
            {
                "0.0.0.0/8",
                "10.0.0.0/8",
                "127.0.0.0/8",
                "172.16.0.0/12",
                "192.168.0.0/16",
                "100.64.0.0/10",
                "169.254.0.0/16",
            },
        ),
        (
            "allow-transfer-https-ipv6",
            "::/0",
            {
                "::/128",
                "::1/128",
                "::ffff:0:0/96",
                "64:ff9b::/96",
                "64:ff9b:1::/48",
                "fc00::/7",
                "fe80::/10",
                "fd00:ec2::254/128",
            },
        ),
    ):
        policy = one(documents, "NetworkPolicy", name, "neha-workers")
        assert policy["spec"]["podSelector"] == worker_transfer, name
        block = policy["spec"]["egress"][0]["to"][0]["ipBlock"]
        assert block["cidr"] == cidr, name
        assert set(block["except"]) == excluded, name
        assert policy["spec"]["egress"][0]["ports"] == transfer_ports, name


kind = load(sys.argv[1])
production = load(sys.argv[2])
cluster = load(sys.argv[3])
cluster_single = load(sys.argv[4])
cluster_expand = load(sys.argv[5])
cluster_contract = load(sys.argv[6])
addons = load(sys.argv[7])
compute_pools_edge = load(sys.argv[8])
compute_pools_pool = load(sys.argv[9])
host_egress_https = load(sys.argv[10])
host_egress_smtp = load(sys.argv[11])

assert not any(document["kind"] == "Job" for document in cluster)
for name in ("neha-host", "neha-space"):
    deployment = one(cluster, "Deployment", name, "neha-system")
    settings = env(deployment["spec"]["template"]["spec"]["containers"][0])
    assert settings["NEHA_MULTI_SPACE"] == "1"

for name, documents in (
    ("neha-schema-expand", cluster_expand),
    ("neha-schema-contract", cluster_contract),
):
    job = one(documents, "Job", name, "neha-system")
    assert job["spec"]["template"]["spec"]["containers"][0]["image"] == (
        "registry.example.com/neha/neha-space:dev"
    )

for documents in (kind, production):
    one(documents, "Namespace", "neha-system")
    one(documents, "Namespace", "neha-workers")
    assert not any(
        document["kind"] in {"ClusterRole", "ClusterRoleBinding"}
        for document in documents
    ), "the baseline must not grant cluster-scoped RBAC"
    assert not any(document["kind"] in {"Pod", "Job"} for document in documents), (
        "Worker Pods and reset Jobs must be created by the Supervisor"
    )
    assert sum(document["kind"] == "ServiceAccount" for document in documents) == 1
    space = one(documents, "Deployment", "neha-space", "neha-system")
    space_container = space["spec"]["template"]["spec"]["containers"][0]
    space_env = env(space_container)
    assert space_env["NEHA_DEPLOYMENT_MODE"] == "standalone"
    assert space_env["NEHA_PG_RUNTIME_ROLE"] == "neha_runtime"
    assert space_env["NEHA_COMPUTE_POOL"] == "default"
    assert space_env["NEHA_COMPUTE_POOLS"] == "default"
    assert any(
        entry["name"] == "NEHA_DATABASE_URL"
        and entry["valueFrom"]["secretKeyRef"] == {
            "name": "neha-database",
            "key": "runtime-url",
        }
        for entry in space_container["env"]
    )
    assert "NEHA_MULTI_SPACE" not in space_env
    pg_egress = one(documents, "NetworkPolicy", "allow-space-postgres", "neha-system")
    if documents is kind:
        one(documents, "Deployment", "neha-postgres", "neha-system")
        one(documents, "Service", "neha-postgres", "neha-system")
        one(documents, "NetworkPolicy", "allow-postgres-from-space", "neha-system")
        assert pg_egress["spec"]["egress"] == [
            {
                "to": [
                    {
                        "podSelector": {
                            "matchLabels": {"app.kubernetes.io/name": "neha-postgres"}
                        }
                    }
                ],
                "ports": [{"protocol": "TCP", "port": 5432}],
            }
        ]
    else:
        assert pg_egress["spec"]["egress"] == [
            {
                "to": [{"ipBlock": {"cidr": "192.0.2.20/32"}}],
                "ports": [{"protocol": "TCP", "port": 5432}],
            }
        ]

    role = one(documents, "Role", "neha-supervisor", "neha-workers")
    verbs = {}
    for rule in role["rules"]:
        for resource in rule["resources"]:
            assert resource not in verbs, f"duplicate RBAC resource {resource}"
            verbs[resource] = set(rule["verbs"])
            assert rule["apiGroups"] == (["batch"] if resource == "jobs" else [""])
    assert verbs == {
        "configmaps": {"create", "get", "list", "patch", "watch"},
        "persistentvolumeclaims": {"create", "delete", "get", "list", "patch", "watch"},
        "secrets": {"create", "delete", "get", "list", "patch"},
        "pods": {"create", "delete", "get", "list", "watch"},
        "jobs": {"create", "delete", "get", "list", "watch"},
    }, verbs

    account = one(documents, "ServiceAccount", "neha-supervisor", "neha-system")
    assert account["automountServiceAccountToken"] is True
    if any(document["kind"] == "Secret" for document in documents):
        one(documents, "Secret", "neha-supervisor-token", "neha-system")
        one(documents, "Secret", "neha-database", "neha-system")
    binding = one(documents, "RoleBinding", "neha-supervisor", "neha-workers")
    assert binding["roleRef"]["kind"] == "Role"
    assert binding["subjects"] == [
        {
            "kind": "ServiceAccount",
            "name": "neha-supervisor",
            "namespace": "neha-system",
        }
    ]

    supervisor = one(documents, "Deployment", "neha-supervisor", "neha-system")
    assert supervisor["spec"]["replicas"] == 1
    assert supervisor["spec"]["strategy"]["type"] == "Recreate"
    pod = supervisor["spec"]["template"]["spec"]
    assert pod["automountServiceAccountToken"] is True
    assert pod["serviceAccountName"] == "neha-supervisor"
    assert pod["terminationGracePeriodSeconds"] == 45
    assert pod["securityContext"]["runAsNonRoot"] is True
    assert pod["securityContext"]["seccompProfile"]["type"] == "RuntimeDefault"
    container = pod["containers"][0]
    assert container["securityContext"]["readOnlyRootFilesystem"] is True
    assert container["securityContext"]["allowPrivilegeEscalation"] is False
    assert container["securityContext"]["capabilities"]["drop"] == ["ALL"]
    settings = env(container)
    assert {
        "NEHA_SUPERVISOR_TOKEN",
        "NEHA_K8S_WORKER_NAMESPACE",
        "NEHA_WORKER_IMAGE",
        "NEHA_WORKER_STORAGE_CLASS",
        "NEHA_WORKER_RUNTIME_CLASS",
        "NEHA_SPACE_URL",
        "NEHA_PUBLIC_HOST",
        "NEHA_CLEANUP_IMAGE",
        "NEHA_SUPERVISOR_MAX_INFLIGHT",
        "NEHA_SUPERVISOR_INTENT_WINDOW_SECONDS",
    } <= settings.keys()
    assert settings["NEHA_K8S_WORKER_NAMESPACE"] == "neha-workers"
    assert settings["NEHA_SPACE_URL"] == "http://neha-space.neha-system.svc.cluster.local:7337"
    assert settings["NEHA_SUPERVISOR_MAX_INFLIGHT"] == "64"
    assert settings["NEHA_SUPERVISOR_INTENT_WINDOW_SECONDS"] == "60"
    assert any(
        entry["name"] == "NEHA_SUPERVISOR_TOKEN"
        and entry["valueFrom"]["secretKeyRef"]["name"] == "neha-supervisor-token"
        for entry in container["env"]
    )
    assert any(
        probe.get("httpGet", {}).get("path") == "/healthz"
        for probe in (
            container["startupProbe"],
            container["readinessProbe"],
            container["livenessProbe"],
        )
    )
    assert container["startupProbe"]["httpGet"]["path"] == "/healthz"
    assert container["livenessProbe"]["httpGet"]["path"] == "/healthz"
    assert container["readinessProbe"]["httpGet"] == {
        "path": "/readyz",
        "port": "http",
    }
    assert container["readinessProbe"]["periodSeconds"] == 2
    assert container["readinessProbe"]["failureThreshold"] == 1
    assert container["lifecycle"]["preStop"]["exec"]["command"] == [
        "/bin/sleep",
        "5",
    ]
    assert settings["NEHA_POD_ADDR"] == "$(POD_IP):8787"
    assert any(
        entry["name"] == "POD_IP"
        and entry["valueFrom"]["fieldRef"]["fieldPath"] == "status.podIP"
        for entry in container["env"]
    )
    assert "NEHA_SUPERVISOR_LEADER_ELECTION" not in settings, (
        "only the Cluster overlays enable Supervisor leader election"
    )
    assert not any(document["kind"] == "Lease" for document in documents)
    assert not any(
        document["kind"] in {"Role", "RoleBinding"}
        and document["metadata"].get("namespace") == "neha-system"
        for document in documents
    )
    for name in (
        "allow-supervisor-to-supervisor",
        "allow-supervisor-from-supervisor",
    ):
        assert not any(
            document["kind"] == "NetworkPolicy"
            and document["metadata"]["name"] == name
            for document in documents
        ), name

    space = one(documents, "Deployment", "neha-space", "neha-system")
    assert space["spec"]["replicas"] == 1
    assert space["spec"]["strategy"]["type"] == "Recreate"
    space_pod = space["spec"]["template"]["spec"]
    assert space_pod["automountServiceAccountToken"] is False
    assert any(
        volume.get("persistentVolumeClaim", {}).get("claimName") == "neha-space-home"
        for volume in space_pod["volumes"]
    )
    space_settings = env(space_pod["containers"][0])
    assert space_settings["NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS"] == "0"
    for probe_name in ("startupProbe", "readinessProbe", "livenessProbe"):
        headers = space_pod["containers"][0][probe_name]["httpGet"]["httpHeaders"]
        assert {"name": "Host", "value": space_settings["NEHA_DOMAIN"]} in headers
    assert space_settings["NEHA_WORKER_SUPERVISOR_URL"] == (
        "http://neha-supervisor.neha-system.svc.cluster.local:8787"
    )
    assert space_settings["NEHA_TRUSTED_PROXIES"]

    for namespace in ("neha-system", "neha-workers"):
        deny = one(documents, "NetworkPolicy", "default-deny", namespace)
        assert deny["spec"]["podSelector"] == {}
        assert set(deny["spec"]["policyTypes"]) == {"Ingress", "Egress"}

    for name in ("allow-public-ipv4", "allow-public-ipv6"):
        policy = one(documents, "NetworkPolicy", name, "neha-workers")
        assert policy["spec"]["podSelector"] == worker_regular, name
        block = policy["spec"]["egress"][0]["to"][0]["ipBlock"]
        if name.endswith("ipv4"):
            assert block["cidr"] == "0.0.0.0/0"
            assert set(block["except"]) == {
                "10.0.0.0/8",
                "172.16.0.0/12",
                "192.168.0.0/16",
                "100.64.0.0/10",
                "169.254.0.0/16",
            }
        else:
            assert block["cidr"] == "::/0"
            assert set(block["except"]) == {
                "fc00::/7",
                "fe80::/10",
                "fd00:ec2::254/128",
            }

    dns = one(documents, "NetworkPolicy", "allow-dns", "neha-workers")
    assert dns["spec"]["podSelector"] == worker_regular
    assert {port["port"] for port in dns["spec"]["egress"][0]["ports"]} == {53}
    space_egress = one(documents, "NetworkPolicy", "allow-space", "neha-workers")
    assert space_egress["spec"]["podSelector"] == worker_regular
    destination = space_egress["spec"]["egress"][0]["to"][0]
    assert destination["namespaceSelector"]["matchLabels"] == {
        "kubernetes.io/metadata.name": "neha-system"
    }
    assert destination["podSelector"]["matchLabels"] == {
        "app.kubernetes.io/name": "neha-space"
    }
    assert space_egress["spec"]["egress"][0]["ports"] == [
        {"protocol": "TCP", "port": 7337}
    ]
    worker_ingress = one(documents, "NetworkPolicy", "allow-workers", "neha-system")
    source = worker_ingress["spec"]["ingress"][0]["from"][0]
    assert source["namespaceSelector"]["matchLabels"] == {
        "kubernetes.io/metadata.name": "neha-workers"
    }
    assert source["podSelector"] == worker_regular
    assert worker_ingress["spec"]["ingress"][0]["ports"] == [
        {"protocol": "TCP", "port": 7337}
    ]
    assert_worker_policies(documents)
    apiserver = one(documents, "NetworkPolicy", "allow-supervisor-apiserver", "neha-system")
    expected_api = (
        (("10.96.0.1/32", 443),)
        if documents is kind
        else (("192.0.2.10/32", 443), ("192.0.2.11/32", 6443))
    )
    assert len(apiserver["spec"]["egress"]) == len(expected_api)
    for rule, (cidr, port) in zip(apiserver["spec"]["egress"], expected_api):
        assert rule["to"] == [{"ipBlock": {"cidr": cidr}}]
        assert rule["ports"] == [{"protocol": "TCP", "port": port}]

storage = one(production, "StorageClass", "neha-rwo")
assert storage["volumeBindingMode"] == "WaitForFirstConsumer"
assert storage["reclaimPolicy"] == "Delete"
supervisor = one(production, "Deployment", "neha-supervisor", "neha-system")
assert env(supervisor["spec"]["template"]["spec"]["containers"][0])[
    "NEHA_WORKER_STORAGE_CLASS"
] == storage["metadata"]["name"]

ingress = one(production, "Ingress", "neha-space", "neha-system")
annotations = ingress["metadata"]["annotations"]
assert int(annotations["nginx.ingress.kubernetes.io/proxy-read-timeout"]) >= 300
assert int(annotations["nginx.ingress.kubernetes.io/proxy-send-timeout"]) >= 300
assert ingress["spec"]["tls"][0]["hosts"] == ["neha.example.com"]
one(production, "Certificate", "neha-space", "neha-system")
one(production, "ClusterIssuer", "neha-letsencrypt-dns01")

gateway = one(cluster, "Deployment", "neha-gateway", "neha-system")
assert gateway["spec"]["replicas"] == 2
gateway_pod = gateway["spec"]["template"]["spec"]
gateway_container = gateway_pod["containers"][0]
assert gateway_container["args"] == ["--role", "gateway"]
gateway_settings = env(gateway_container)
assert gateway_settings["NEHA_GATEWAY_ROOT_UPSTREAMS"] == (
    "http://neha-host.neha-system.svc.cluster.local:7337"
)
assert gateway_settings["NEHA_LOCAL_COMPUTE_POOLS"] == "default"
assert gateway_settings["NEHA_COMPUTE_POOL_GATEWAYS"] == ""
assert gateway_settings["NEHA_GATEWAY_POOL_ONLY"] == "0"
assert gateway_settings["NEHA_PG_GATEWAY_ROLE"] == "neha_gateway"
assert any(
    entry["name"] == "NEHA_GATEWAY_SECRET"
    and entry["valueFrom"]["secretKeyRef"] == {
        "name": "neha-gateway-secret",
        "key": "secret",
    }
    for entry in gateway_container["env"]
)
assert any(
    entry["name"] == "NEHA_DATABASE_URL"
    and entry["valueFrom"]["secretKeyRef"] == {
        "name": "neha-database",
        "key": "gateway-url",
    }
    for entry in gateway_container["env"]
)
one(cluster, "Service", "neha-gateway", "neha-system")

host = one(cluster, "Deployment", "neha-host", "neha-system")
assert host["spec"]["replicas"] == 2
assert host["spec"]["template"]["spec"]["containers"][0]["args"] == ["--role", "host"]
host_container = host["spec"]["template"]["spec"]["containers"][0]
host_env = {entry["name"]: entry for entry in host_container["env"]}
assert "NEHA_KEK" not in host_env
assert host_env["NEHA_MAX_SPACES"]["value"] == "0"
assert host_env["NEHA_OPERATOR_TOKEN"]["valueFrom"]["secretKeyRef"] == {
    "name": "neha-operator-token",
    "key": "token",
}
assert host_env["NEHA_COMPUTE_POOL"]["value"] == "default"
assert host_env["NEHA_COMPUTE_POOLS"]["value"] == "default"
assert host_env["NEHA_LOCAL_COMPUTE_POOLS"]["value"] == "default"
one(cluster, "Service", "neha-host", "neha-system")

space = one(cluster, "Deployment", "neha-space", "neha-system")
assert space["spec"]["replicas"] == 3
assert space["spec"]["strategy"]["type"] == "RollingUpdate"
space_container = space["spec"]["template"]["spec"]["containers"][0]
assert space_container["args"] == ["--role", "space"]
space_env = {entry["name"]: entry for entry in space_container["env"]}
assert space_env["NEHA_DEPLOYMENT_MODE"]["value"] == "cluster"
assert space_env["NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS"]["value"] == "0"
assert space_env["NEHA_COMPUTE_POOL"]["value"] == "default"
assert space_env["NEHA_COMPUTE_POOLS"]["value"] == "default"
assert space_env["NEHA_BOT_SPACE_URL"]["value"] == (
    "http://neha-gateway.neha-system.svc.cluster.local:7337"
)
assert space_env["NEHA_POD_ADDR"]["value"] == "$(POD_IP):7337"
assert space_env["POD_IP"]["valueFrom"]["fieldRef"]["fieldPath"] == "status.podIP"
assert space_env["NEHA_DATABASE_URL"]["valueFrom"]["secretKeyRef"]["name"] == "neha-database"
assert not any(
    document["kind"] == "PersistentVolumeClaim"
    and document["metadata"]["name"] == "neha-space-home"
    for document in cluster
)
space_volumes = {
    volume["name"]: volume for volume in space["spec"]["template"]["spec"]["volumes"]
}
assert "emptyDir" in space_volumes["home"]
assert space_container["startupProbe"]["httpGet"]["path"] == "/healthz"
assert space_container["readinessProbe"]["httpGet"]["path"] == "/readyz"
assert space_container["livenessProbe"]["httpGet"]["path"] == "/healthz"
assert all(
    "tcpSocket" not in probe
    for probe in (
        space_container["startupProbe"],
        space_container["readinessProbe"],
        space_container["livenessProbe"],
    )
)

supervisor = one(cluster, "Deployment", "neha-supervisor", "neha-system")
assert supervisor["spec"]["replicas"] == 2
assert supervisor["spec"]["strategy"]["type"] == "RollingUpdate"
assert supervisor["spec"]["strategy"]["rollingUpdate"] == {
    "maxSurge": 1,
    "maxUnavailable": 0,
}
supervisor_pod = supervisor["spec"]["template"]["spec"]
assert supervisor_pod["terminationGracePeriodSeconds"] == 45
supervisor_container = supervisor_pod["containers"][0]
supervisor_env = env(supervisor_container)
assert supervisor_env["NEHA_POD_ADDR"] == "$(POD_IP):8787"
assert supervisor_env["NEHA_SUPERVISOR_LEADER_ELECTION"] == "true"
assert supervisor_container["readinessProbe"]["httpGet"] == {
    "path": "/readyz",
    "port": "http",
}
assert supervisor_container["readinessProbe"]["periodSeconds"] == 2
assert supervisor_container["readinessProbe"]["failureThreshold"] == 1
assert supervisor_container["lifecycle"]["preStop"]["exec"]["command"] == [
    "/bin/sleep",
    "5",
]

lease = one(cluster, "Lease", "neha-supervisor-leader", "neha-system")
assert lease["apiVersion"] == "coordination.k8s.io/v1"
assert lease["spec"]["leaseDurationSeconds"] == 15
leader_role = one(cluster, "Role", "neha-supervisor-leader", "neha-system")
assert leader_role["rules"] == [
    {
        "apiGroups": ["coordination.k8s.io"],
        "resources": ["leases"],
        "resourceNames": ["neha-supervisor-leader"],
        "verbs": ["get", "update", "patch"],
    }
]
leader_binding = one(cluster, "RoleBinding", "neha-supervisor-leader", "neha-system")
assert leader_binding["roleRef"] == {
    "apiGroup": "rbac.authorization.k8s.io",
    "kind": "Role",
    "name": "neha-supervisor-leader",
}
assert leader_binding["subjects"] == [
    {
        "kind": "ServiceAccount",
        "name": "neha-supervisor",
        "namespace": "neha-system",
    }
]

supervisor_peer = {"podSelector": {"matchLabels": {"app.kubernetes.io/name": "neha-supervisor-k8s"}}}
supervisor_egress = one(
    cluster, "NetworkPolicy", "allow-supervisor-to-supervisor", "neha-system"
)
assert supervisor_egress["spec"]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-supervisor-k8s"
}
assert supervisor_egress["spec"]["policyTypes"] == ["Egress"]
assert supervisor_egress["spec"]["egress"] == [
    {"to": [supervisor_peer], "ports": [{"protocol": "TCP", "port": 8787}]}
]
supervisor_ingress = one(
    cluster, "NetworkPolicy", "allow-supervisor-from-supervisor", "neha-system"
)
assert supervisor_ingress["spec"]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-supervisor-k8s"
}
assert supervisor_ingress["spec"]["policyTypes"] == ["Ingress"]
assert supervisor_ingress["spec"]["ingress"] == [
    {"from": [supervisor_peer], "ports": [{"protocol": "TCP", "port": 8787}]}
]

for name, selector, minimum in (
    ("neha-gateway", "neha-gateway", 1),
    ("neha-host", "neha-host", 1),
    ("neha-space", "neha-space", 2),
    ("neha-supervisor", "neha-supervisor-k8s", 1),
):
    budget = one(cluster, "PodDisruptionBudget", name, "neha-system")
    assert budget["spec"]["minAvailable"] == minimum
    assert budget["spec"]["selector"]["matchLabels"] == {
        "app.kubernetes.io/name": selector
    }

ingress = one(cluster, "Ingress", "neha-gateway", "neha-system")
assert ingress["metadata"]["annotations"]["nginx.ingress.kubernetes.io/proxy-body-size"] == "110m"
assert ingress["metadata"]["annotations"]["nginx.ingress.kubernetes.io/proxy-read-timeout"] == "3600"
assert ingress["metadata"]["annotations"]["nginx.ingress.kubernetes.io/proxy-send-timeout"] == "3600"
assert {rule["host"] for rule in ingress["spec"]["rules"]} == {
    "neha.example.com",
    "*.neha.example.com",
}
for rule in ingress["spec"]["rules"]:
    assert rule["http"]["paths"][0]["backend"]["service"]["name"] == "neha-gateway"
import_ingress = one(cluster, "Ingress", "neha-gateway-import", "neha-system")
import_annotations = import_ingress["metadata"]["annotations"]
assert import_annotations["nginx.ingress.kubernetes.io/proxy-body-size"] == "0"
assert import_annotations["nginx.ingress.kubernetes.io/proxy-request-buffering"] == "off"
assert import_annotations["nginx.ingress.kubernetes.io/proxy-read-timeout"] == "3600"
assert import_annotations["nginx.ingress.kubernetes.io/proxy-send-timeout"] == "3600"
assert import_annotations["nginx.ingress.kubernetes.io/ssl-redirect"] == "true"
assert import_ingress["spec"]["ingressClassName"] == "nginx"
assert import_ingress["spec"]["tls"] == [
    {"hosts": ["neha.example.com"], "secretName": "neha-gateway-tls"}
]
assert import_ingress["spec"]["rules"] == [
    {
        "host": "neha.example.com",
        "http": {
            "paths": [
                {
                    "path": "/api/host/admin/spaces/import",
                    "pathType": "Exact",
                    "backend": {
                        "service": {"name": "neha-gateway", "port": {"number": 7337}}
                    },
                }
            ]
        },
    }
]
for name in ("allow-ingress-controller", "allow-workers"):
    policy = one(cluster, "NetworkPolicy", name, "neha-system")
    assert policy["spec"]["podSelector"]["matchLabels"] == {
        "app.kubernetes.io/name": "neha-gateway"
    }
worker_ingress = one(cluster, "NetworkPolicy", "allow-workers", "neha-system")
source = worker_ingress["spec"]["ingress"][0]["from"][0]
assert source["namespaceSelector"]["matchLabels"] == {
    "kubernetes.io/metadata.name": "neha-workers"
}
assert source["podSelector"] == worker_regular
assert_worker_policies(cluster)
worker_egress = one(cluster, "NetworkPolicy", "allow-space", "neha-workers")
assert worker_egress["spec"]["podSelector"] == worker_regular
assert worker_egress["spec"]["egress"][0]["to"][0]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-gateway"
}
system_from_gateway = one(cluster, "NetworkPolicy", "allow-system-from-gateway", "neha-system")
assert system_from_gateway["spec"]["ingress"][0]["from"][0]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-gateway"
}
gateway_to_system = one(cluster, "NetworkPolicy", "allow-gateway-to-system", "neha-system")
assert gateway_to_system["spec"]["egress"][0]["to"][0]["podSelector"]["matchExpressions"][0]["values"] == [
    "neha-space",
    "neha-host",
]
host_to_space = one(cluster, "NetworkPolicy", "allow-host-to-space", "neha-system")
assert host_to_space["spec"]["egress"][0]["to"][0]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-space"
}
space_from_host = one(cluster, "NetworkPolicy", "allow-space-from-host", "neha-system")
assert space_from_host["spec"]["ingress"][0]["from"][0]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-host"
}
supervisor_to_gateway = one(cluster, "NetworkPolicy", "allow-supervisor-to-gateway", "neha-system")
assert supervisor_to_gateway["spec"]["egress"][0]["to"][0]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-gateway"
}
gateway_from_supervisor = one(cluster, "NetworkPolicy", "allow-gateway-from-supervisor", "neha-system")
assert gateway_from_supervisor["spec"]["ingress"][0]["from"][0]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-supervisor-k8s"
}
gateway_from_system = one(cluster, "NetworkPolicy", "allow-gateway-from-system", "neha-system")
assert gateway_from_system["spec"]["ingress"][0]["from"][0]["podSelector"]["matchExpressions"][0]["values"] == [
    "neha-space",
    "neha-host",
]
assert gateway_from_system["spec"]["ingress"][0]["ports"] == [
    {"protocol": "TCP", "port": 7337}
]
system_to_gateway = one(cluster, "NetworkPolicy", "allow-system-to-gateway", "neha-system")
assert system_to_gateway["spec"]["podSelector"]["matchExpressions"][0]["values"] == [
    "neha-space",
    "neha-host",
]
assert system_to_gateway["spec"]["egress"][0]["to"][0]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-gateway"
}
assert system_to_gateway["spec"]["egress"][0]["ports"] == [
    {"protocol": "TCP", "port": 7337}
]
assert not any(
    document["kind"] == "NetworkPolicy"
    and document["metadata"]["name"] == "allow-space-postgres"
    for document in cluster
), "Cluster overlays use allow-cluster-postgres instead of allow-space-postgres"
cluster_postgres = one(cluster, "NetworkPolicy", "allow-cluster-postgres", "neha-system")
assert cluster_postgres["spec"]["podSelector"]["matchExpressions"][0]["values"] == [
    "neha-gateway",
    "neha-space",
    "neha-host",
    "neha-schema-expand",
    "neha-schema-contract",
]
assert cluster_postgres["spec"]["egress"][0]["to"][0]["ipBlock"]["cidr"] == "192.0.2.20/32"
assert cluster_postgres["spec"]["egress"][0]["ports"] == [
    {"protocol": "TCP", "port": 5432}
]
cluster_object_store = one(cluster, "NetworkPolicy", "allow-cluster-object-store", "neha-system")
assert cluster_object_store["spec"]["podSelector"]["matchLabels"] == {
    "app.kubernetes.io/name": "neha-space"
}
assert cluster_object_store["spec"]["egress"][0]["to"][0]["ipBlock"]["cidr"] == "192.0.2.21/32"
assert cluster_object_store["spec"]["egress"][0]["ports"] == [
    {"protocol": "TCP", "port": 443}
]
cluster_transfer_store = one(
    cluster, "NetworkPolicy", "allow-cluster-transfer-object-store", "neha-workers"
)
assert cluster_transfer_store["spec"]["podSelector"] == worker_transfer
assert cluster_transfer_store["spec"]["egress"] == [
    {
        "to": [{"ipBlock": {"cidr": "192.0.2.21/32"}}],
        "ports": transfer_ports,
    }
]

for label, documents in (
    ("kind", kind),
    ("production", production),
    ("cluster", cluster),
    ("cluster-single", cluster_single),
):
    assert not any(document["kind"] == "DaemonSet" for document in documents), (
        f"{label} must not include the optional prepull DaemonSet"
    )
    assert not any(
        document["kind"] == "PriorityClass"
        or (
            document["kind"] == "Deployment"
            and document["metadata"]["name"] == "neha-worker-overprovision"
        )
        for document in documents
    ), f"{label} must not include the optional overprovision objects"

prepull = one(addons, "DaemonSet", "neha-worker-image-prepull", "neha-workers")
prepull_pod = prepull["spec"]["template"]["spec"]
assert prepull["spec"]["template"]["metadata"]["labels"].get("neha.worker") is None
assert prepull_pod["automountServiceAccountToken"] is False
assert prepull_pod["securityContext"]["runAsNonRoot"] is True
assert prepull_pod["securityContext"]["seccompProfile"]["type"] == "RuntimeDefault"
prepull_container = prepull_pod["containers"][0]
assert prepull_container["image"] == supervisor_env["NEHA_WORKER_IMAGE"]
assert prepull_container["securityContext"]["allowPrivilegeEscalation"] is False
assert prepull_container["securityContext"]["capabilities"]["drop"] == ["ALL"]
assert prepull_container["securityContext"]["readOnlyRootFilesystem"] is True
assert set(prepull_container["resources"]["requests"]) == {
    "cpu",
    "memory",
    "ephemeral-storage",
}
assert set(prepull_container["resources"]["limits"]) == {
    "cpu",
    "memory",
    "ephemeral-storage",
}

overprovision = one(
    addons, "Deployment", "neha-worker-overprovision", "neha-workers"
)
overprovision_pod = overprovision["spec"]["template"]["spec"]
assert overprovision["spec"]["replicas"] >= 1
assert overprovision["spec"]["template"]["metadata"]["labels"].get(
    "neha.worker"
) is None
assert overprovision_pod["priorityClassName"] == "neha-worker-overprovision"
assert overprovision_pod["automountServiceAccountToken"] is False
assert overprovision_pod["securityContext"]["runAsNonRoot"] is True
overprovision_container = overprovision_pod["containers"][0]
assert "pause" in overprovision_container["image"]
assert overprovision_container["securityContext"][
    "allowPrivilegeEscalation"
] is False
assert overprovision_container["securityContext"]["capabilities"]["drop"] == ["ALL"]
assert overprovision_container["securityContext"]["readOnlyRootFilesystem"] is True
assert set(overprovision_container["resources"]["requests"]) == {
    "cpu",
    "memory",
    "ephemeral-storage",
}
assert set(overprovision_container["resources"]["limits"]) == {
    "cpu",
    "memory",
    "ephemeral-storage",
}
overprovision_priority = one(
    addons, "PriorityClass", "neha-worker-overprovision"
)
assert overprovision_priority["value"] == -10
assert overprovision_priority["globalDefault"] is False

single_gateway = one(cluster_single, "Deployment", "neha-gateway", "neha-system")
single_gateway_env = env(single_gateway["spec"]["template"]["spec"]["containers"][0])
assert single_gateway_env["NEHA_GATEWAY_SINGLE_SPACE_ADDRESS"] == "default"
assert single_gateway_env["NEHA_GATEWAY_ROOT_UPSTREAMS"] == (
    "http://neha-host.neha-system.svc.cluster.local:7337"
)
assert single_gateway_env["NEHA_LOCAL_COMPUTE_POOLS"] == "default"
assert single_gateway_env["NEHA_COMPUTE_POOL_GATEWAYS"] == ""
assert single_gateway_env["NEHA_GATEWAY_POOL_ONLY"] == "0"
for name, role in (("neha-host", "host"), ("neha-space", "space")):
    deployment = one(cluster_single, "Deployment", name, "neha-system")
    container = deployment["spec"]["template"]["spec"]["containers"][0]
    assert container["args"] == ["--role", role]
    settings = env(container)
    assert settings["NEHA_MULTI_SPACE"] == "0"
    assert "NEHA_MASTER_KEY" not in settings
single_space = one(cluster_single, "Deployment", "neha-space", "neha-system")
single_space_container = single_space["spec"]["template"]["spec"]["containers"][0]
assert env(single_space_container)["NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS"] == "0"
assert_worker_policies(cluster_single)
assert single_space_container["startupProbe"]["httpGet"]["path"] == "/healthz"
assert single_space_container["readinessProbe"]["httpGet"]["path"] == "/readyz"
assert single_space_container["livenessProbe"]["httpGet"]["path"] == "/healthz"
assert single_space["spec"]["strategy"]["rollingUpdate"] == {
    "maxSurge": "100%",
    "maxUnavailable": 0,
}
single_ingress = one(cluster_single, "Ingress", "neha-gateway", "neha-system")
assert {rule["host"] for rule in single_ingress["spec"]["rules"]} == {"neha.example.com"}
assert single_ingress["spec"]["tls"] == [
    {"hosts": ["neha.example.com"], "secretName": "neha-gateway-tls"}
]
assert [
    document["metadata"]["name"]
    for document in cluster_single
    if document["kind"] == "Ingress"
] == ["neha-gateway"], "cluster-single must render only the neha-gateway Ingress"
assert not any(
    document["kind"] == "Ingress"
    and document["metadata"]["name"] == "neha-gateway-import"
    for document in cluster_single
), "cluster-single must not render the import Ingress; SingleOrigin rejects imports"
single_certificate = one(cluster_single, "Certificate", "neha-gateway", "neha-system")
assert single_certificate["spec"]["dnsNames"] == ["neha.example.com"]
assert {
    document["metadata"]["name"]
    for document in cluster_single
    if document["kind"] == "NetworkPolicy"
} == {
    document["metadata"]["name"]
    for document in cluster
    if document["kind"] == "NetworkPolicy"
}
for label, documents in (("cluster", cluster), ("cluster-single", cluster_single)):
    assert not any(
        document["kind"] == "NetworkPolicy"
        and document["metadata"]["name"]
        in {
            "allow-gateway-to-remote-compute-pools",
            "allow-pool-gateway-from-edge",
        }
        for document in documents
    ), f"{label} must not include the optional compute-pool NetworkPolicies"

for label, documents in (("cluster", cluster), ("cluster-single", cluster_single)):
    assert not any(
        document["kind"] == "NetworkPolicy"
        and document["metadata"]["name"] in {"allow-host-public-https", "allow-host-smtp"}
        for document in documents
    ), f"{label} must not include the optional Host egress policies"
host_https = one(
    host_egress_https, "NetworkPolicy", "allow-host-public-https", "neha-system"
)
assert host_https["spec"]["podSelector"] == {
    "matchLabels": {"app.kubernetes.io/name": "neha-host"}
}
assert len(host_https["spec"]["egress"]) == 2
assert {
    (port["protocol"], port["port"])
    for rule in host_https["spec"]["egress"]
    for port in rule["ports"]
} == {("TCP", 443)}
assert not any(
    document["kind"] == "NetworkPolicy"
    and document["metadata"]["name"] == "allow-host-smtp"
    for document in host_egress_https
), "the Host egress component must not enable SMTP by default"
host_smtp = one(
    host_egress_smtp, "NetworkPolicy", "allow-host-smtp", "neha-system"
)
assert host_smtp["spec"]["podSelector"] == host_https["spec"]["podSelector"]
assert {
    (port["protocol"], port["port"])
    for rule in host_smtp["spec"]["egress"]
    for port in rule["ports"]
} == {("TCP", 465), ("TCP", 587)}

edge_gateway = one(
    compute_pools_edge, "Deployment", "neha-gateway", "neha-system"
)
edge_gateway_env = env(edge_gateway["spec"]["template"]["spec"]["containers"][0])
assert edge_gateway_env["NEHA_LOCAL_COMPUTE_POOLS"] == "default"
assert edge_gateway_env["NEHA_GATEWAY_TRUSTED_PROXIES"] == "10.42.0.0/16"
assert edge_gateway_env["NEHA_COMPUTE_POOL_GATEWAYS"] == (
    "pool-b=https://pool-b.neha.example.com"
)
assert edge_gateway_env["NEHA_GATEWAY_POOL_ONLY"] == "0"
edge_host_env = env(
    one(compute_pools_edge, "Deployment", "neha-host", "neha-system")["spec"][
        "template"
    ]["spec"]["containers"][0]
)
assert edge_host_env["NEHA_COMPUTE_POOLS"] == "default,pool-b"
assert edge_host_env["NEHA_LOCAL_COMPUTE_POOLS"] == "default"
edge_policy = one(
    compute_pools_edge,
    "NetworkPolicy",
    "allow-gateway-to-remote-compute-pools",
    "neha-system",
)
assert edge_policy["spec"]["egress"] == [
    {
        "to": [{"ipBlock": {"cidr": "203.0.113.10/32"}}],
        "ports": [{"protocol": "TCP", "port": 443}],
    }
]
assert not any(
    document["metadata"]["name"] == "allow-pool-gateway-from-edge"
    for document in compute_pools_edge
    if document["kind"] == "NetworkPolicy"
)

pool_gateway = one(
    compute_pools_pool, "Deployment", "neha-gateway", "neha-system"
)
pool_gateway_env = env(pool_gateway["spec"]["template"]["spec"]["containers"][0])
assert pool_gateway_env["NEHA_GATEWAY_POOL_ONLY"] == "1"
assert pool_gateway_env["NEHA_GATEWAY_ROOT_UPSTREAMS"] == ""
assert pool_gateway_env["NEHA_LOCAL_COMPUTE_POOLS"] == "pool-b"
assert pool_gateway_env["NEHA_COMPUTE_POOL_GATEWAYS"] == ""
assert pool_gateway_env["NEHA_GATEWAY_TRUSTED_PROXIES"] == (
    "198.51.100.0/24,10.244.0.0/16"
)
assert "NEHA_GATEWAY_SINGLE_SPACE_ADDRESS" not in pool_gateway_env
pool_space_env = env(
    one(compute_pools_pool, "Deployment", "neha-space", "neha-system")["spec"][
        "template"
    ]["spec"]["containers"][0]
)
assert pool_space_env["NEHA_COMPUTE_POOL"] == "pool-b"
assert not any(
    document["kind"] == "Deployment"
    and document["metadata"]["name"] == "neha-host"
    for document in compute_pools_pool
), "the Pool Gateway overlay must not render a Host"
assert not any(
    document["kind"] in {"Ingress", "Certificate"}
    for document in compute_pools_pool
), "the Pool Gateway overlay must not expose public ingress"
pool_edge_policy = one(
    compute_pools_pool,
    "NetworkPolicy",
    "allow-pool-gateway-from-edge",
    "neha-system",
)
assert pool_edge_policy["spec"]["ingress"] == [
    {
        "from": [{"ipBlock": {"cidr": "198.51.100.0/24"}}],
        "ports": [{"protocol": "TCP", "port": 7337}],
    }
]
assert not any(
    document["metadata"]["name"] == "allow-ingress-controller"
    for document in compute_pools_pool
    if document["kind"] == "NetworkPolicy"
), "the Pool Gateway overlay must not admit the ingress controller"
one(compute_pools_pool, "Deployment", "neha-supervisor", "neha-system")
one(compute_pools_pool, "NetworkPolicy", "allow-supervisor-apiserver", "neha-system")
one(compute_pools_pool, "NetworkPolicy", "allow-gateway-to-system", "neha-system")

print("Structural checks passed: single-active Deployments, scoped RBAC, deny-by-default policies, storage, and ingress.")
PY

"$python_bin" "$root/tests/audit.py" --rendered-dir "$tmp"

"$root/configure-production.sh" \
  neha.test.example registry.test.example/neha 10.42.0.0/16 ops@test.example \
  "$tmp/configured-production" 10.96.0.1/32 192.0.2.11/32
bash "$root/tests/smoke-safety.sh"

echo "All Kubernetes manifests passed validation."
