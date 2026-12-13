#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd "$root/../.." && pwd)
kubectl_bin=${KUBECTL:-kubectl}

if [[ $# -lt 4 || $# -gt 8 ]]; then
  echo "usage: $0 <domain> <registry-prefix> <ingress-cidr> <acme-email> [output-dir] [api-service-cidr] [control-plane-cidr] [postgres-cidr]" >&2
  exit 2
fi

domain=$1
registry=$2
trusted_proxies=$3
email=$4
output=${5:-/tmp/neha-k8s-production-$domain}
api_service_cidr=${6:-192.0.2.10/32}
control_plane_cidr=${7:-192.0.2.11/32}
postgres_cidr=${8:-192.0.2.20/32}

command -v "$kubectl_bin" >/dev/null || {
  echo "kubectl is required" >&2
  exit 1
}

normalized_cidrs=$(python3 - "$domain" "$trusted_proxies" "$api_service_cidr" "$control_plane_cidr" "$postgres_cidr" <<'PY'
import ipaddress
import re
import sys

domain, proxies, api, control, postgres = sys.argv[1:]
if not re.fullmatch(r"[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?", domain) or ".." in domain:
    raise SystemExit("domain must be a lowercase DNS name")
for label in domain.split("."):
    if not re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label):
        raise SystemExit(f"invalid domain label: {label}")
for value in (proxies, api, control, postgres):
    print(ipaddress.ip_network(value, strict=False))
PY
)
mapfile -t cidr_values <<< "$normalized_cidrs"
trusted_proxies=${cidr_values[0]}
api_service_cidr=${cidr_values[1]}
control_plane_cidr=${cidr_values[2]}
postgres_cidr=${cidr_values[3]}

python3 - "$output" "$repo_root" <<'PY'
from pathlib import Path
import sys
output = Path(sys.argv[1]).resolve()
repo = Path(sys.argv[2]).resolve()
if output == repo or repo in output.parents:
    raise SystemExit("output directory must be outside the repository")
PY
if [[ -e "$output" ]]; then
  echo "output directory already exists: $output" >&2
  exit 2
fi
mkdir -p "$output"
cp -a "$root/." "$output/"

python3 - "$output" "$domain" "$registry" "$trusted_proxies" "$email" "$api_service_cidr" "$control_plane_cidr" "$postgres_cidr" <<'PY'
from pathlib import Path
import sys

root = Path(sys.argv[1])
domain, registry, proxies, email, api, control, postgres = sys.argv[2:]

def replace(path, old, new):
    text = path.read_text(encoding="utf-8")
    if old not in text:
        raise SystemExit(f"{path} does not contain {old}")
    path.write_text(text.replace(old, new), encoding="utf-8")

replace(root / "base/space.yaml", "neha.example.com", domain)
replace(root / "base/space.yaml", "192.0.2.10/32", proxies)
replace(root / "base/supervisor.yaml", "neha.example.com", domain)
replace(root / "base/network-policies.yaml", "192.0.2.10/32", api)
replace(root / "base/network-policies.yaml", "192.0.2.11/32", control)
replace(root / "base/network-policies.yaml", "192.0.2.20/32", postgres)
replace(root / "overlays/production/ingress.yaml", "neha.example.com", domain)
replace(root / "overlays/production/ingress.yaml", "ops@example.com", email)
replace(root / "overlays/production/kustomization.yaml", "registry.example.com/neha", registry.rstrip("/"))
PY

"$kubectl_bin" kustomize "$output/overlays/production" > "$output/rendered.yaml"
python3 - "$output/rendered.yaml" "$domain" "$registry" "$trusted_proxies" "$api_service_cidr" "$control_plane_cidr" "$postgres_cidr" <<'PY'
import sys
import yaml

path, domain, registry, proxies, api, control, postgres = sys.argv[1:]
docs = [doc for doc in yaml.safe_load_all(open(path, encoding="utf-8")) if doc]

def one(kind, name):
    return next(doc for doc in docs if doc["kind"] == kind and doc["metadata"]["name"] == name)

def env(container):
    return {entry["name"]: entry.get("value") for entry in container.get("env", [])}

ingress = one("Ingress", "neha-space")
assert ingress["spec"]["tls"][0]["hosts"] == [domain]
assert {rule["host"] for rule in ingress["spec"]["rules"]} == {domain}
certificate = one("Certificate", "neha-space")
assert certificate["spec"]["dnsNames"] == [domain]
space = one("Deployment", "neha-space")
container = space["spec"]["template"]["spec"]["containers"][0]
settings = env(container)
assert settings["NEHA_DOMAIN"] == domain
assert settings["NEHA_PUBLIC_HOST"] == domain
assert settings["NEHA_PUBLIC_URL"] == f"https://{domain}"
assert settings["NEHA_BOT_HOST"] == domain
assert settings["NEHA_TRUSTED_PROXIES"] == proxies
assert "NEHA_MULTI_SPACE" not in settings
for probe in ("startupProbe", "readinessProbe", "livenessProbe"):
    assert {"name": "Host", "value": domain} in container[probe]["httpGet"]["httpHeaders"]
supervisor = one("Deployment", "neha-supervisor")
assert env(supervisor["spec"]["template"]["spec"]["containers"][0])["NEHA_PUBLIC_HOST"] == domain
policy = one("NetworkPolicy", "allow-supervisor-apiserver")
assert policy["spec"]["egress"][0]["to"][0]["ipBlock"]["cidr"] == api
assert policy["spec"]["egress"][1]["to"][0]["ipBlock"]["cidr"] == control
pg_policy = one("NetworkPolicy", "allow-space-postgres")
assert pg_policy["spec"]["egress"][0]["to"][0]["ipBlock"]["cidr"] == postgres
print(f"configured domain={domain} registry={registry} trusted_proxies={proxies} postgres={postgres}")
PY

printf 'Create Secrets neha-supervisor-token and neha-database (runtime-url) in neha-system before apply.\n'
printf 'Apply with: %s apply -k %s/overlays/production\n' "$kubectl_bin" "$output"
printf 'Before first Space start, have the DBA run: psql -f %s/catalog-reader.sql\n' "$output"
