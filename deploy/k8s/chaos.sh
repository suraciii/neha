#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd "$root/../.." && pwd)
run_id="$(date -u +%Y%m%d-%H%M%S)-$$"
run_tmp=$(mktemp -d "${TMPDIR:-/tmp}/neha-cluster-chaos.XXXXXX")
chmod 700 "$run_tmp"
evidence=${EVIDENCE_DIR:-/data/workspaces/neha-project-context/evidence/cluster-ha-chaos/$run_id}
mkdir -p "$evidence"
chmod 700 "$evidence"
cluster=${KIND_CLUSTER_NAME:-neha-t4-4}
context="kind-$cluster"
kind_bin=${KIND:-kind}
kubectl_bin=${KUBECTL:-kubectl}
docker_bin=${DOCKER:-docker}
pg_name=${PG_CONTAINER:-neha-t44-pg}
s3_name=${S3_CONTAINER:-neha-t44-seaweed}
s3_host_port=${S3_HOST_PORT:-18333}
image=neha-space:chaos-1
supervisor_image=neha-supervisor-k8s:chaos
created_cluster=0
drained_node=
sampler_pid=
watch_pid=
delete_watch_pid=
port_forward_pid=
single_space_ws_pid=
cluster_ready=0
single_space=${NEHA_CHAOS_SINGLE_SPACE:-0}
dry_run=${NEHA_CHAOS_DRY_RUN:-0}
chaos_domain=${NEHA_CHAOS_DOMAIN:-neha.example.com}

if [[ $single_space != 0 && $single_space != 1 ]]; then
  echo "NEHA_CHAOS_SINGLE_SPACE must be 0 or 1" >&2
  exit 1
fi
if [[ $dry_run != 0 && $dry_run != 1 ]]; then
  echo "NEHA_CHAOS_DRY_RUN must be 0 or 1" >&2
  exit 1
fi
chaos_domain=$(python3 - "$chaos_domain" <<'PY'
import ipaddress
import re
import sys

host = sys.argv[1].strip().lower().rstrip(".")
labels = host.split(".")
if not host or len(host) > 253 or any(
    not re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
    for label in labels
):
    raise SystemExit("NEHA_CHAOS_DOMAIN must be one bare host name")
try:
    address = ipaddress.ip_address(host)
except ValueError:
    address = None
if host == "localhost" or host.endswith(".localhost") or (
    address is not None and address.is_loopback
):
    raise SystemExit("Cluster chaos requires a non-Local NEHA_CHAOS_DOMAIN")
print(host)
PY
)

k() {
  "$kubectl_bin" --kubeconfig "$run_tmp/kubeconfig" --context "$context" "$@"
}

cleanup() {
  local status=$?
  trap - EXIT
  for pid in "$sampler_pid" "$watch_pid" "$delete_watch_pid" "$port_forward_pid" "$single_space_ws_pid"; do
    if [[ -n "$pid" ]]; then
      kill "$pid" 2>/dev/null || true
      pkill -TERM -P "$pid" 2>/dev/null || true
    fi
  done
  if [[ -n "$drained_node" ]] && [[ $cluster_ready == 1 ]]; then
    k uncordon "$drained_node" >/dev/null 2>&1 || true
  fi
  if [[ $created_cluster == 1 && ${KEEP_CLUSTER:-0} != 1 ]]; then
    "$kind_bin" delete cluster --name "$cluster" >/dev/null 2>&1 || true
  fi
  if [[ $dry_run != 1 && ${KEEP_CONTAINERS:-0} != 1 ]]; then
    "$docker_bin" rm -f "$pg_name" "$s3_name" >/dev/null 2>&1 || true
  fi
  if ! sanitize_evidence; then
    status=1
  fi
  printf '%s\n' "$status" > "$evidence/exit-code.txt"
  chmod -R go-rwx "$evidence"
  rm -rf -- "$run_tmp"
  exit "$status"
}

sanitize_evidence() {
  python3 - "$evidence" <<'PY'
from pathlib import Path
import re
import sys

root = Path(sys.argv[1])
sensitive = re.compile(
    r"(?i)(set-cookie|authorization:|bearer |cookie|__auth\?code=|"
    r"handoff.*code|password|secret|token|kek|host-key|runtime-url|gateway-url|init-url)"
)
for path in sorted(root.rglob("*")):
    if not path.is_file() or path.is_symlink():
        continue
    try:
        text = path.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        continue
    lines = ["[REDACTED]\n" if sensitive.search(line) else line for line in text.splitlines(keepends=True)]
    updated = "".join(lines)
    if updated != text:
        path.write_text(updated, encoding="utf-8")
    if sensitive.search(updated):
        raise SystemExit(f"sensitive marker remains in {path}")
PY
  chmod -R go-rwx "$evidence"
}

trap cleanup EXIT
trap 'exit 143' TERM INT
trap 'echo "chaos.sh failed at line $LINENO" >&2' ERR
exec > >(tee "$evidence/run.log") 2>&1

tools=("$kubectl_bin" python3)
if [[ $dry_run != 1 ]]; then
  tools+=("$kind_bin" "$docker_bin" curl git base64)
fi
for tool in "${tools[@]}"; do
  command -v "$tool" >/dev/null || {
    echo "$tool is required" >&2
    exit 1
  }
done
python3 -c 'import yaml' >/dev/null

render_manifests() {
  local pg_ip=$1
  local s3_ip=$2
  local overlay="$root/overlays/cluster"
  if [[ $single_space == 1 ]]; then
    overlay="$root/overlays/cluster-single"
  fi
  "$kubectl_bin" kustomize "$overlay" > "$run_tmp/cluster-raw.yaml"
  "$kubectl_bin" kustomize "$root/overlays/cluster/jobs/expand" > "$run_tmp/expand-raw.yaml"
  "$kubectl_bin" kustomize "$root/overlays/cluster/jobs/contract" > "$run_tmp/contract-raw.yaml"
  {
    cat "$run_tmp/cluster-raw.yaml"
    printf '\n---\n'
    cat "$run_tmp/expand-raw.yaml"
    printf '\n---\n'
    cat "$run_tmp/contract-raw.yaml"
  } > "$run_tmp/all-raw.yaml"
  python3 - "$run_tmp/all-raw.yaml" "$run_tmp/namespaces.yaml" \
    "$run_tmp/resources.yaml" "$run_tmp/jobs" "$pg_ip" "$s3_ip" "$image" \
    "$supervisor_image" "$run_id" "$gateway_port" "$chaos_domain" "$single_space" <<'PY'
from pathlib import Path
import sys
import yaml

(
    source,
    namespaces_path,
    resources_path,
    jobs_dir,
    pg_ip,
    s3_ip,
    image,
    supervisor_image,
    run_id,
    gateway_port,
    chaos_domain,
    single_space,
) = sys.argv[1:]
jobs_dir = Path(jobs_dir)
jobs_dir.mkdir(parents=True, exist_ok=True)
root_authority = f"{chaos_domain}:{gateway_port}"
root_origin = f"https://{root_authority}"
documents = [document for document in yaml.safe_load_all(Path(source).read_text()) if document]
namespaces = []
resources = []
for document in documents:
    kind = document.get("kind")
    if kind in {"Ingress", "Certificate"}:
        continue
    metadata = document.setdefault("metadata", {})
    metadata.setdefault("labels", {})["neha.chaos/run"] = run_id
    if kind == "Namespace":
        namespaces.append(document)
        continue
    if kind == "ConfigMap" and metadata.get("name") == "neha-space-config":
        config = document["data"]["config.toml"].replace(
            "https://s3.eu-central-1.amazonaws.com", f"http://{s3_ip}:8333"
        ).replace('bucket = "replace-neha-spaces"', 'bucket = "chaos"')
        document["data"]["config.toml"] = config
    if kind == "NetworkPolicy":
        name = metadata.get("name")
        if name == "allow-cluster-postgres":
            document["spec"]["egress"][0]["to"][0]["ipBlock"]["cidr"] = f"{pg_ip}/32"
        if name == "allow-cluster-object-store":
            document["spec"]["egress"][0]["to"][0]["ipBlock"]["cidr"] = f"{s3_ip}/32"
            document["spec"]["egress"][0]["ports"][0]["port"] = 8333
    if kind in {"Deployment", "Job"}:
        for container in document["spec"]["template"]["spec"]["containers"]:
            if "neha-space" in str(container.get("image", "")):
                container["image"] = image
                container["imagePullPolicy"] = "IfNotPresent"
            elif "neha-supervisor-k8s" in str(container.get("image", "")):
                container["image"] = supervisor_image
                container["imagePullPolicy"] = "IfNotPresent"
            for entry in container.get("env", []):
                if entry["name"] in {"NEHA_DOMAIN", "NEHA_PUBLIC_HOST", "NEHA_BOT_HOST"}:
                    entry["value"] = chaos_domain
                elif entry["name"] == "NEHA_PUBLIC_URL":
                    entry["value"] = root_origin
                elif entry["name"] in {"NEHA_TRUSTED_PROXIES", "NEHA_GATEWAY_TRUSTED_PROXIES"}:
                    entry["value"] = "10.244.0.0/16"
            for probe_name in ("startupProbe", "readinessProbe", "livenessProbe"):
                probe = container.get(probe_name, {}).get("httpGet", {})
                for header in probe.get("httpHeaders", []):
                    if header.get("name") == "Host":
                        header["value"] = root_authority
    if kind == "Job":
        (jobs_dir / f"{metadata['name']}.yaml").write_text(yaml.safe_dump(document, sort_keys=False))
    else:
        resources.append(document)
Path(namespaces_path).write_text(yaml.safe_dump_all(namespaces, sort_keys=False))
Path(resources_path).write_text(yaml.safe_dump_all(resources, sort_keys=False))
PY
}

validate_chaos_manifests() {
  python3 - "$run_tmp/resources.yaml" "$run_tmp/jobs" "$single_space" \
    "$chaos_domain" "$root_authority" "$root_origin" <<'PY'
from pathlib import Path
import sys
import yaml

resources_path, jobs_dir, single_space, domain, authority, origin = sys.argv[1:]
documents = list(yaml.safe_load_all(Path(resources_path).read_text()))
documents.extend(
    document
    for path in Path(jobs_dir).glob("*.yaml")
    for document in yaml.safe_load_all(path.read_text())
    if document
)
deployments = {
    document["metadata"]["name"]: document
    for document in documents
    if document.get("kind") == "Deployment"
}
for document in documents:
    if document.get("kind") not in {"Deployment", "Job"}:
        continue
    for container in document["spec"]["template"]["spec"]["containers"]:
        settings = {entry["name"]: entry.get("value", "") for entry in container.get("env", [])}
        for name in ("NEHA_DOMAIN", "NEHA_PUBLIC_HOST", "NEHA_BOT_HOST", "NEHA_PUBLIC_URL"):
            if name in settings:
                assert "localhost" not in settings[name].lower(), (name, settings[name])
        if "NEHA_DOMAIN" in settings:
            assert settings["NEHA_DOMAIN"] == domain
        if "NEHA_PUBLIC_URL" in settings:
            assert settings["NEHA_PUBLIC_URL"] == origin
        for probe_name in ("startupProbe", "readinessProbe", "livenessProbe"):
            for header in container.get(probe_name, {}).get("httpGet", {}).get("httpHeaders", []):
                if header.get("name") == "Host":
                    assert header["value"] == authority, header
if single_space == "1":
    gateway = deployments["neha-gateway"]["spec"]["template"]["spec"]["containers"][0]
    gateway_env = {entry["name"]: entry.get("value", "") for entry in gateway["env"]}
    assert gateway_env["NEHA_GATEWAY_SINGLE_SPACE_ADDRESS"] == "default"
    for name, role in (("neha-host", "host"), ("neha-space", "space")):
        container = deployments[name]["spec"]["template"]["spec"]["containers"][0]
        assert container["args"] == ["--role", role, "--single-origin"]
        settings = {entry["name"]: entry.get("value", "") for entry in container["env"]}
        assert settings["NEHA_MULTI_SPACE"] == "0"
print(f"Chaos manifests valid: mode={single_space} domain={domain} origin={origin}")
PY
}

if [[ $dry_run == 1 ]]; then
  gateway_port=${NEHA_CHAOS_GATEWAY_PORT:-54321}
  root_authority="$chaos_domain:$gateway_port"
  root_origin="https://$root_authority"
  render_manifests 192.0.2.20 192.0.2.21
  validate_chaos_manifests
  echo "Chaos dry-run passed: mode=$single_space domain=$chaos_domain origin=$root_origin"
  exit 0
fi

cat > "$run_tmp/kind.yaml" <<'YAML'
kind: Cluster
apiVersion: kind.x-k8s.io/v1alpha4
nodes:
  - role: control-plane
  - role: worker
  - role: worker
YAML

if "$kind_bin" get clusters | tr ' ' '\n' | grep -Fxq "$cluster"; then
  "$kind_bin" export kubeconfig --name "$cluster" --kubeconfig "$run_tmp/kubeconfig"
else
  "$kind_bin" create cluster --name "$cluster" --config "$run_tmp/kind.yaml" \
    --kubeconfig "$run_tmp/kubeconfig" --wait 120s
  created_cluster=1
fi
cluster_ready=1
[[ $(k config current-context) == "$context" ]]
k wait --for=condition=Ready node --all --timeout=120s

"$docker_bin" rm -f "$pg_name" "$s3_name" >/dev/null 2>&1 || true
"$docker_bin" run -d --name "$pg_name" --network kind -p 54370:5432 \
  -e POSTGRES_PASSWORD=neha postgres:17-alpine >/dev/null
"$docker_bin" run -d --name "$s3_name" --network kind -p "$s3_host_port:8333" \
  chrislusf/seaweedfs@sha256:7ca46aeae2f223b37e5d91593c17ab37738eec6df6ab69b48a0487f7643342b9 \
  server -s3 -dir=/data >/dev/null
for _ in $(seq 1 60); do
  if "$docker_bin" exec "$pg_name" pg_isready -U postgres >/dev/null 2>&1 \
    && curl -fsS --max-time 2 "http://127.0.0.1:$s3_host_port/" >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
"$docker_bin" exec "$pg_name" pg_isready -U postgres
curl -fsS --max-time 5 -X PUT "http://127.0.0.1:$s3_host_port/chaos"
pg_ip=$("$docker_bin" inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$pg_name")
s3_ip=$("$docker_bin" inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$s3_name")
[[ -n "$pg_ip" && -n "$s3_ip" ]]
gateway_port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')
root_authority="$chaos_domain:$gateway_port"
root_origin="https://$root_authority"

"$docker_bin" exec -i "$pg_name" psql -U postgres -d postgres -v ON_ERROR_STOP=1 <<'SQL'
DO $$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_runtime') THEN
    CREATE ROLE neha_runtime LOGIN PASSWORD 'neha_runtime';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_gateway') THEN
    CREATE ROLE neha_gateway LOGIN PASSWORD 'neha_gateway';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_migrate_reader') THEN
    CREATE ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate_reader';
  END IF;
END $$;
SQL

if [[ ${SKIP_BUILD:-0} != 1 ]]; then
  unset CARGO_TARGET_DIR
  cargo build --locked -p neha-app --features postgres
fi
binary="$repo/target/debug/neha"
[[ -x "$binary" ]]
mkdir -p "$run_tmp/image"
cp "$binary" "$run_tmp/image/neha"
cat > "$run_tmp/image/Dockerfile" <<'DOCKERFILE'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha
COPY neha /usr/local/bin/neha
USER 10001:10001
ENV NEHA_HOME=/data HOME=/data/home NEHA_BIND=0.0.0.0
ENTRYPOINT ["neha", "serve", "--port", "7337"]
DOCKERFILE
"$docker_bin" build -t "$image" "$run_tmp/image" >/dev/null
"$docker_bin" tag "$image" neha-space:chaos-2
"$docker_bin" tag neha-supervisor-k8s:dev "$supervisor_image"
"$docker_bin" save "$image" neha-space:chaos-2 "$supervisor_image" -o "$run_tmp/image.tar"
"$kind_bin" load image-archive --name "$cluster" "$run_tmp/image.tar"

render_manifests "$pg_ip" "$s3_ip"
validate_chaos_manifests

k apply -f "$run_tmp/namespaces.yaml"
runtime_url="postgres://neha_runtime:neha_runtime@$pg_ip:5432/postgres"
gateway_url="postgres://neha_gateway:neha_gateway@$pg_ip:5432/postgres"
init_url="postgres://postgres:neha@$pg_ip:5432/postgres"
k -n neha-system create secret generic neha-database \
  --from-literal=runtime-url="$runtime_url" \
  --from-literal=gateway-url="$gateway_url" \
  --from-literal=init-url="$init_url" \
  --dry-run=client -o yaml | k apply -f - >/dev/null
k -n neha-system create secret generic neha-gateway-secret \
  --from-literal=secret=kind-only-chaos-secret \
  --dry-run=client -o yaml | k apply -f - >/dev/null
k -n neha-system create secret generic neha-host-key \
  --from-literal=key="$(printf '22%.0s' {1..32})" \
  --dry-run=client -o yaml | k apply -f - >/dev/null
k -n neha-system create secret generic neha-operator-token \
  --from-literal=token=kind-only-operator-token \
  --dry-run=client -o yaml | k apply -f - >/dev/null
k -n neha-system create secret generic neha-kek \
  --from-literal=kek="$(printf '11%.0s' {1..32})" \
  --dry-run=client -o yaml | k apply -f - >/dev/null
k -n neha-system create secret generic neha-storage \
  --from-literal=access-key-id=chaos \
  --from-literal=secret-access-key=chaos-secret \
  --dry-run=client -o yaml | k apply -f - >/dev/null
k -n neha-system create secret generic neha-supervisor-token \
  --from-literal=token=kind-only-supervisor-token \
  --dry-run=client -o yaml | k apply -f - >/dev/null

k apply -f "$run_tmp/jobs/neha-schema-expand.yaml"
k -n neha-system wait --for=condition=complete job/neha-schema-expand --timeout=300s
k apply -f "$run_tmp/resources.yaml"
for deployment in neha-gateway neha-host neha-space neha-supervisor; do
  k -n neha-system rollout status "deployment/$deployment" --timeout=300s
done

start_port_forward() {
  while true; do
    k -n neha-system port-forward service/neha-gateway "$gateway_port:7337" \
      >> "$evidence/gateway-port-forward.log" 2>&1 || true
    sleep 0.2
  done
}
start_port_forward &
port_forward_pid=$!
for _ in $(seq 1 60); do
  if curl -fsS --max-time 2 -H "Host: $root_authority" "http://127.0.0.1:$gateway_port/healthz" >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
curl -fsS --max-time 5 -H "Host: $root_authority" "http://127.0.0.1:$gateway_port/healthz" > "$evidence/gateway-healthz.json"

if [[ $single_space == 1 ]]; then
  operator_token=$(k -n neha-system get secret neha-operator-token -o jsonpath='{.data.token}' | base64 -d)
else
  operator_token=$(k -n neha-system exec deployment/neha-host -- cat /data/host/operator-token)
fi
OPERATOR_TOKEN="$operator_token" python3 - <<'PY' | curl -fsS --max-time 10 -X POST \
  "http://127.0.0.1:$gateway_port/api/host/setup" \
  -H "Host: $root_authority" -H "Origin: $root_origin" \
  -H 'Content-Type: application/json' --data @- \
  -D "$run_tmp/setup.headers" -o "$run_tmp/setup.json"
import json
import os
print(json.dumps({
    "token": os.environ["OPERATOR_TOKEN"],
    "email": "owner@example.com",
    "display_name": "Owner",
    "password": "correct horse battery staple",
}))
PY
cp "$run_tmp/setup.headers" "$evidence/setup.headers"
unset operator_token
echo "Operator setup complete."

host_cookie=$(python3 - "$run_tmp/setup.headers" <<'PY'
from pathlib import Path
import sys
for line in Path(sys.argv[1]).read_text().splitlines():
    if line.lower().startswith("set-cookie:") and "neha_host=" in line:
        print(line.split(":", 1)[1].strip().split(";", 1)[0])
        break
PY
)
[[ -n "$host_cookie" ]]
if [[ $single_space == 1 ]]; then
  curl -fsS --max-time 10 -H "Host: $root_authority" \
    -H "Cookie: $host_cookie" "http://127.0.0.1:$gateway_port/api/host/config" \
    -o "$run_tmp/config.json"
  space_id=$(python3 - "$run_tmp/config.json" <<'PY'
import json
from pathlib import Path
import sys
print(json.loads(Path(sys.argv[1]).read_text())["default_space_id"])
PY
)
  account_id=$(python3 - "$run_tmp/setup.json" <<'PY'
import json
from pathlib import Path
import sys
print(json.loads(Path(sys.argv[1]).read_text())["id"])
PY
)
  [[ -n "$space_id" && -n "$account_id" ]]
  echo "Default Space bootstrapped at the root origin: $space_id"
  protocol_version=$(python3 - "$repo/crates/neha/src/surface.rs" <<'PY'
import re
from pathlib import Path
import sys
match = re.search(r"pub const PROTOCOL_VERSION: u16 = (\d+);", Path(sys.argv[1]).read_text())
assert match
print(match.group(1))
PY
)
  rm -f "$run_tmp/single-space-ws-stop"
  NEHA_CHAOS_COOKIE="$host_cookie" python3 "$root/single-space-ws.py" \
    --port "$gateway_port" --host "$root_authority" --protocol-version "$protocol_version" \
    --space-id "$space_id" --account-id "$account_id" \
    --stop-file "$run_tmp/single-space-ws-stop" \
    --evidence "$evidence/single-space-ws.json" --timeout 180 \
    > "$evidence/single-space-ws.log" 2>&1 &
  single_space_ws_pid=$!
  for _ in $(seq 1 60); do
    if [[ -f "$evidence/single-space-ws.json" ]] \
      && python3 - "$evidence/single-space-ws.json" <<'PY'
import json
from pathlib import Path
import sys
evidence = json.loads(Path(sys.argv[1]).read_text())
raise SystemExit(0 if evidence.get("connections", 0) >= 1 else 1)
PY
    then
      break
    fi
    sleep 0.2
  done
  python3 - "$evidence/single-space-ws.json" <<'PY'
import json
from pathlib import Path
import sys
evidence = json.loads(Path(sys.argv[1]).read_text())
assert evidence.get("connections", 0) >= 1, evidence
PY
else
  curl -fsS --max-time 10 -X POST "http://127.0.0.1:$gateway_port/api/host/spaces" \
    -H "Host: $root_authority" -H "Origin: $root_origin" \
    -H "Cookie: $host_cookie" -H 'Content-Type: application/json' \
    --data '{"name":"Home","address":"home"}' -o "$run_tmp/space.json"
  space_id=$(python3 - "$run_tmp/space.json" <<'PY'
import json
from pathlib import Path
import sys
print(json.loads(Path(sys.argv[1]).read_text())["space"]["id"])
PY
)
  [[ -n "$space_id" ]]
  echo "Space created: $space_id"
  curl -fsS --max-time 10 -X POST \
    "http://127.0.0.1:$gateway_port/api/host/spaces/$space_id/enter" \
    -H "Host: $root_authority" -H "Origin: $root_origin" \
    -H "Cookie: $host_cookie" -H 'Content-Type: application/json' \
    --data '{}' -o "$run_tmp/handoff.json"
  handoff_path=$(python3 - "$run_tmp/handoff.json" <<'PY'
from urllib.parse import urlsplit
import json
from pathlib import Path
import sys
url = urlsplit(json.loads(Path(sys.argv[1]).read_text())["url"])
print(url.path + ("?" + url.query if url.query else ""))
PY
)
  curl -sS --max-time 10 --resolve "home.$chaos_domain:$gateway_port:127.0.0.1" \
    -H "Referer: $root_origin/" \
    "http://home.$chaos_domain:$gateway_port$handoff_path" \
    -D "$run_tmp/handoff.headers" -o /dev/null
  cp "$run_tmp/handoff.headers" "$evidence/handoff.headers"
  token=$(python3 - "$run_tmp/handoff.headers" "$space_id" <<'PY'
from pathlib import Path
import sys
needle = f"neha_space_{sys.argv[2]}="
for line in Path(sys.argv[1]).read_text().splitlines():
    if line.lower().startswith("set-cookie:") and needle in line:
        print(line.split(":", 1)[1].strip().split(";", 1)[0].split("=", 1)[1])
        break
PY
)
  [[ -n "$token" ]]
  echo "Space handoff complete."
fi

k get pods -n neha-system -w -o custom-columns='NAME:.metadata.name,PHASE:.status.phase,NODE:.spec.nodeName' \
  | while IFS= read -r line; do printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$line"; done \
  > "$evidence/pods-watch.txt" &
watch_pid=$!
(
  while true; do
    if [[ $single_space == 1 ]]; then
      code=$(curl -sS --max-time 2 -o /dev/null -w '%{http_code}' \
        -H "Host: $root_authority" -H "Cookie: $host_cookie" \
        "http://127.0.0.1:$gateway_port/api/me" 2>/dev/null) || code=000
    else
      code=$(curl -sS --max-time 2 -o /dev/null -w '%{http_code}' \
        --resolve "home.$chaos_domain:$gateway_port:127.0.0.1" \
        -H "Authorization: Bearer $token" \
        "http://home.$chaos_domain:$gateway_port/api/me" 2>/dev/null) || code=000
    fi
    printf '%s,%s\n' "$(date +%s%3N)" "$code"
    sleep 0.2
  done
) > "$evidence/client-samples.csv" &
sampler_pid=$!

{
  git -C "$repo" rev-parse HEAD
  "$docker_bin" image inspect "$image" --format '{{.Id}}'
  printf 'cluster=%s\nrun=%s\n' "$cluster" "$run_id"
} > "$evidence/metadata.txt"

k -n neha-system set image deployment/neha-gateway gateway=neha-space:chaos-2
k -n neha-system set image deployment/neha-host host=neha-space:chaos-2
k -n neha-system set image deployment/neha-space space=neha-space:chaos-2
for deployment in neha-gateway neha-host neha-space; do
  k -n neha-system rollout status "deployment/$deployment" --timeout=300s
done | tee "$evidence/rollout.txt"

for _ in $(seq 1 60); do
  if curl -fsS --max-time 2 -H "Host: $root_authority" "http://127.0.0.1:$gateway_port/healthz" >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
if [[ $single_space == 1 ]]; then
  touch "$run_tmp/single-space-ws-stop"
  wait "$single_space_ws_pid"
  single_space_ws_pid=
  python3 - "$evidence/single-space-ws.json" <<'PY'
import json
from pathlib import Path
import sys
evidence = json.loads(Path(sys.argv[1]).read_text())
assert evidence.get("completed") is True, evidence
assert evidence.get("reconnects", 0) >= 1, evidence
PY
  curl -fsS --max-time 10 -H "Host: $root_authority" \
    -H "Cookie: $host_cookie" "http://127.0.0.1:$gateway_port/api/me" >/dev/null
else
  curl -fsS --max-time 5 --resolve "home.$chaos_domain:$gateway_port:127.0.0.1" \
    -H "Authorization: Bearer $token" \
    "http://home.$chaos_domain:$gateway_port/api/me" >/dev/null
fi
old_owner=$("$docker_bin" exec "$pg_name" psql -U postgres -d postgres -Atc \
  "SELECT owner_pod_id FROM space_leases WHERE space_id = '$space_id'")
[[ -n "$old_owner" ]]
old_addr=$("$docker_bin" exec "$pg_name" psql -U postgres -d postgres -Atc \
  "SELECT pod_addr FROM cluster_nodes WHERE pod_id = '$old_owner'")
old_ip=${old_addr%:*}
target_pod=$(k -n neha-system get pods -l app.kubernetes.io/name=neha-space -o json \
  | python3 -c 'import json,sys; ip=sys.argv[1]; data=json.load(sys.stdin); print(next(p["metadata"]["name"] for p in data["items"] if p["status"].get("podIP")==ip))' "$old_ip")
drained_node=$(k -n neha-system get pod "$target_pod" -o jsonpath='{.spec.nodeName}')
(
  while k -n neha-system get pod "$target_pod" >/dev/null 2>&1; do
    sleep 0.1
  done
  date +%s%3N > "$run_tmp/kill-at"
) &
delete_watch_pid=$!
k drain "$drained_node" --ignore-daemonsets --delete-emptydir-data --timeout=300s \
  | tee "$evidence/drain.txt"
wait "$delete_watch_pid"
delete_watch_pid=
kill_at=$(cat "$run_tmp/kill-at")
new_owner=
new_addr=
rto_ms=
for _ in $(seq 1 300); do
  new_owner=$("$docker_bin" exec "$pg_name" psql -U postgres -d postgres -Atc \
    "SELECT owner_pod_id FROM space_leases WHERE space_id = '$space_id'")
  if [[ -n "$new_owner" && "$new_owner" != "$old_owner" ]]; then
    new_addr=$("$docker_bin" exec "$pg_name" psql -U postgres -d postgres -Atc \
      "SELECT pod_addr FROM cluster_nodes WHERE pod_id = '$new_owner'")
    new_ip=${new_addr%:*}
    ready=$(k -n neha-system get pods -l app.kubernetes.io/name=neha-space -o json \
      | python3 -c 'import json,sys; ip=sys.argv[1]; data=json.load(sys.stdin); print(any(p["status"].get("podIP")==ip and any(c["type"]=="Ready" and c["status"]=="True" for c in p["status"].get("conditions",[])) for p in data["items"]))' "$new_ip")
    if [[ "$ready" == True ]]; then
      rto_ms=$(( $(date +%s%3N) - kill_at ))
      break
    fi
  fi
  sleep 0.1
done
if [[ -z "$rto_ms" ]]; then
  echo "No Ready replacement Owner: old=$old_owner new=${new_owner:-none} addr=${new_addr:-none}" >&2
  exit 1
fi
printf 'old_owner=%s\nnew_owner=%s\nnew_addr=%s\nrto_ms=%s\n' \
  "$old_owner" "$new_owner" "$new_addr" "$rto_ms" > "$evidence/rto.txt"
[[ $rto_ms -le 16000 ]]
k uncordon "$drained_node" | tee -a "$evidence/drain.txt"
drained_node=

kill "$sampler_pid" 2>/dev/null || true
sampler_pid=
kill "$watch_pid" 2>/dev/null || true
pkill -TERM -P "$watch_pid" 2>/dev/null || true
watch_pid=
python3 - "$evidence/client-samples.csv" "$evidence/summary.json" "$rto_ms" <<'PY'
import csv
import json
from pathlib import Path
import sys

samples = Path(sys.argv[1])
summary_path = Path(sys.argv[2])
rto_ms = int(sys.argv[3])
rows = list(csv.reader(samples.open()))
codes = [row[1] for row in rows if len(row) == 2]
five_xx = sum(code.startswith("5") for code in codes)
failures = sum(code != "200" for code in codes)
maximum = 0
current = 0
for code in codes:
    current = current + 1 if code != "200" else 0
    maximum = max(maximum, current)
summary = {
    "samples": len(codes),
    "http_200": codes.count("200"),
    "http_5xx": five_xx,
    "non_200": failures,
    "max_consecutive_non_200": maximum,
    "drain_rto_ms": rto_ms,
}
summary_path.write_text(json.dumps(summary, indent=2) + "\n")
print(json.dumps(summary, indent=2))
if five_xx > 10:
    raise SystemExit("Gateway returned more than ten 5xx responses")
if maximum > 10:
    raise SystemExit("Gateway interruption exceeded two seconds")
PY

if [[ ${SKIP_CONTRACT:-0} != 1 ]]; then
  current_label=$("$docker_bin" exec "$pg_name" psql -U postgres -d postgres -Atc \
    "SELECT app_version FROM cluster_nodes WHERE app_version IS NOT NULL ORDER BY last_heartbeat DESC LIMIT 1")
  [[ -n "$current_label" ]]
  for _ in $(seq 1 200); do
    old_nodes=$("$docker_bin" exec "$pg_name" psql -U postgres -d postgres -Atc \
      "SELECT COUNT(*) FROM cluster_nodes WHERE last_heartbeat >= now() - interval '15 seconds' AND (app_version IS NULL OR app_version <> '$current_label')")
    [[ "$old_nodes" == 0 ]] && break
    sleep 0.1
  done
  [[ "$old_nodes" == 0 ]]
  k -n neha-system delete job neha-schema-contract --ignore-not-found
  k apply -f "$run_tmp/jobs/neha-schema-contract.yaml"
  k -n neha-system wait --for=condition=complete job/neha-schema-contract --timeout=300s
fi

echo "Cluster chaos completed: RTO ${rto_ms}ms, Gateway 5xx within budget."
