#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd "$root/../.." && pwd)
run_id="$(date -u +%Y%m%d-%H%M%S)-$$"
run_tmp=$(mktemp -d "${TMPDIR:-/tmp}/neha-k8s-smoke.XXXXXX")
chmod 700 "$run_tmp"
kubeconfig="$run_tmp/kubeconfig"
CREATED_MANIFEST="$run_tmp/created"
: > "$CREATED_MANIFEST"
cluster=${KIND_CLUSTER_NAME:-neha-t3-2}
context="kind-$cluster"
evidence_root=${EVIDENCE_ROOT:-/data/workspaces/neha-project-context/evidence/cluster-k8s-smoke}
evidence_base=${EVIDENCE_DIR:-$evidence_root}
evidence="$evidence_base/$run_id"
space_image=${SPACE_IMAGE:-neha-space:dev}
worker_image=${WORKER_IMAGE:-neha-worker:dev}
supervisor_image=${SUPERVISOR_IMAGE:-neha-supervisor-k8s:dev}
model_image=${MODEL_IMAGE:-neha-smoke-model:dev}
space_source_commit=${SPACE_SOURCE_COMMIT:-unknown}
harness_patch=${HARNESS_PATCH:-}
token=kind-only-not-a-secret
supervisor_port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')
space_port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')
supervisor_url=http://127.0.0.1:$supervisor_port
space_url=http://127.0.0.1:$space_port
model_host=neha-smoke-model.neha-system.svc.cluster.local

mkdir -p "$evidence/supervisor-contract" "$evidence/network-policy" "$evidence/e2e-preview-product" "$evidence/blocked-on-t1-3"
chmod 700 "$evidence"

kind_bin=${KIND:-kind}
kubectl_bin=${KUBECTL:-kubectl}
docker_bin=${DOCKER:-docker}
for tool in "$kind_bin" "$kubectl_bin" "$docker_bin" curl python3 git; do
  command -v "$tool" >/dev/null || {
    echo "$tool is required" >&2
    exit 1
  }
done
python3 -c 'import yaml' >/dev/null 2>&1 || {
  echo "python3 with PyYAML is required for the NetworkPolicy manifest check" >&2
  exit 1
}

cluster_ready=0
space_pid=
supervisor_pid=

k() {
  "$kubectl_bin" --kubeconfig "$kubeconfig" --context "$context" "$@"
}

# shellcheck source=smoke/cleanup.sh
source "$root/smoke/cleanup.sh"
# shellcheck source=smoke/control-plane.sh
source "$root/smoke/control-plane.sh"

sanitize_evidence() {
  python3 - "$evidence" <<'PY'
from pathlib import Path
import re
import sys

root = Path(sys.argv[1])
sensitive = re.compile(r"(?i)(set-cookie|cookie|__auth\?code=|handoff.*code|code.*handoff)")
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
  if grep -rIl -iE 'set-cookie|cookie|__auth\?code=' "$evidence"; then
    echo "sensitive session material remains in evidence" >&2
    return 1
  fi
  chmod -R go-rwx "$evidence"
}

cleanup() {
  local status=$?
  trap - EXIT
  if [[ $cluster_ready == 1 ]]; then
    if ! cleanup_created; then
      status=1
    fi
    if ! {
      k get pods,services,networkpolicies -A -o json \
        | python3 -c '
import json
import sys
run_id = sys.argv[1]
data = json.load(sys.stdin)
leaks = []
for item in data["items"]:
    name = item["metadata"]["name"]
    labels = item["metadata"].get("labels", {})
    if run_id in name or labels.get("neha.smoke/run") == run_id:
        kind = item["kind"]
        namespace = item["metadata"].get("namespace", "-")
        leaks.append(f"{kind}/{namespace}/{name}")
if leaks:
    raise SystemExit("smoke resources leaked: " + ", ".join(leaks))
print("no smoke resources remain")
' "$run_id"
    } > "$evidence/cleanup-get.txt" 2>&1; then
      status=1
    fi
  fi
  if [[ -n "$space_pid" ]]; then
    kill "$space_pid" 2>/dev/null || true
  fi
  if [[ -n "$supervisor_pid" ]]; then
    kill "$supervisor_pid" 2>/dev/null || true
  fi
  if ! sanitize_evidence; then
    status=1
  fi
  printf '%s\n' "$status" > "$evidence/exit-code.txt"
  chmod -R go-rwx "$evidence"
  rm -rf -- "$run_tmp"
  exit "$status"
}
trap 'exit 143' TERM INT
trap cleanup EXIT

exec > >(tee "$evidence/run.log") 2>&1

if "$kind_bin" get clusters | tr ' ' '\n' | grep -Fxq "$cluster"; then
  "$kind_bin" export kubeconfig --name "$cluster" --kubeconfig "$kubeconfig"
else
  "$kind_bin" create cluster --name "$cluster" --kubeconfig "$kubeconfig" --wait 120s
fi
cluster_ready=1
[[ $(k config current-context) == "$context" ]]
k wait --for=condition=Ready node --all --timeout=120s
preflight_control_plane
api_service_ip=$API_SERVICE_IP
control_plane_ip=$CONTROL_PLANE_IP
control_plane_port=$CONTROL_PLANE_PORT
if [[ ${SMOKE_PREFLIGHT_ONLY:-0} == 1 ]]; then
  exit 0
fi

if [[ ${SKIP_BUILD:-0} != 1 ]]; then
  unset CARGO_TARGET_DIR
  cargo_profile=${CARGO_PROFILE:-release-fast}
  echo "==> build neha-space:dev (profile=${cargo_profile})"
  "$docker_bin" build -f "$repo/deploy/space.Dockerfile" \
    --build-arg "CARGO_PROFILE=${cargo_profile}" -t neha-space:dev "$repo"
  echo "==> build neha-worker:dev (profile=${cargo_profile})"
  "$docker_bin" build -f "$repo/deploy/space.Dockerfile" --target worker \
    --build-arg "CARGO_PROFILE=${cargo_profile}" -t neha-worker:dev "$repo"
  echo "==> build neha-supervisor-k8s:dev (profile=${cargo_profile})"
  "$docker_bin" build -f "$root/supervisor.Dockerfile" \
    --build-arg "CARGO_PROFILE=${cargo_profile}" -t neha-supervisor-k8s:dev "$repo"
  echo "==> build neha-smoke-model:dev"
  "$docker_bin" build -f "$root/smoke-model/Dockerfile" -t neha-smoke-model:dev "$root/smoke-model"
fi

if [[ "$space_image" != neha-space:dev ]]; then
  "$docker_bin" tag "$space_image" neha-space:dev
fi
if [[ "$worker_image" != neha-worker:dev ]]; then
  "$docker_bin" tag "$worker_image" neha-worker:dev
fi
if [[ "$supervisor_image" != neha-supervisor-k8s:dev ]]; then
  "$docker_bin" tag "$supervisor_image" neha-supervisor-k8s:dev
fi
if [[ "$model_image" != neha-smoke-model:dev ]]; then
  "$docker_bin" tag "$model_image" neha-smoke-model:dev
fi

images=(neha-space:dev neha-worker:dev neha-supervisor-k8s:dev neha-smoke-model:dev)
image_index=0
for image in "${images[@]}"; do
  image_index=$((image_index + 1))
  archive="$run_tmp/image-$image_index.tar"
  "$docker_bin" save "$image" -o "$archive"
  "$kind_bin" load image-archive --name "$cluster" "$archive"
done

{
  printf 'run_id=%s\ncluster=%s\ncontext=%s\n' "$run_id" "$cluster" "$context"
  printf 'git_sha=%s\n' "$(git -C "$repo" rev-parse HEAD)"
  printf 'space_source_commit=%s\n' "$space_source_commit"
  "$docker_bin" image inspect neha-space:dev neha-worker:dev neha-supervisor-k8s:dev neha-smoke-model:dev \
    --format '{{.RepoTags}} {{.Id}}'
  if [[ -n "$harness_patch" ]]; then
    cp "$harness_patch" "$evidence/e2e-preview-product/harness-patch.diff"
    sha256sum "$harness_patch" | tee "$evidence/e2e-preview-product/harness-patch.sha256"
  fi
} > "$evidence/metadata.txt"
chmod 600 "$evidence/metadata.txt"

echo "==> verify Kind network policy manifests"
"$kubectl_bin" kustomize "$root/overlays/kind" > "$run_tmp/kind-network.yaml"
python3 - "$run_tmp/kind-network.yaml" <<'PY' | tee "$evidence/network-policy/manifest-check.txt"
import sys
import yaml

documents = [
    document
    for document in yaml.safe_load_all(open(sys.argv[1], encoding="utf-8"))
    if document
]

def one(name, namespace):
    matches = [
        document
        for document in documents
        if document["kind"] == "NetworkPolicy"
        and document["metadata"]["name"] == name
        and document["metadata"].get("namespace") == namespace
    ]
    assert len(matches) == 1, (name, namespace)
    return matches[0]

regular = {
    "matchLabels": {"neha.worker": "1"},
    "matchExpressions": [
        {"key": "neha.role", "operator": "NotIn", "values": ["transfer"]}
    ],
}
transfer = {
    "matchLabels": {"neha.worker": "1"},
    "matchExpressions": [
        {"key": "neha.role", "operator": "In", "values": ["transfer"]}
    ],
}
regular_ipv4 = {
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "100.64.0.0/10",
    "169.254.0.0/16",
}
regular_ipv6 = {"fc00::/7", "fe80::/10", "fd00:ec2::254/128"}
transfer_ipv4 = regular_ipv4 | {"0.0.0.0/8", "127.0.0.0/8"}
transfer_ipv6 = regular_ipv6 | {
    "::/128",
    "::1/128",
    "::ffff:0:0/96",
    "64:ff9b::/96",
    "64:ff9b:1::/48",
}
for name in ("allow-dns", "allow-space", "allow-public-ipv4", "allow-public-ipv6"):
    assert one(name, "neha-workers")["spec"]["podSelector"] == regular, name
for name in (
    "allow-transfer-dns",
    "allow-transfer-https-ipv4",
    "allow-transfer-https-ipv6",
):
    assert one(name, "neha-workers")["spec"]["podSelector"] == transfer, name
for name, cidr, expected in (
    ("allow-public-ipv4", "0.0.0.0/0", regular_ipv4),
    ("allow-public-ipv6", "::/0", regular_ipv6),
):
    block = one(name, "neha-workers")["spec"]["egress"][0]["to"][0]["ipBlock"]
    assert block["cidr"] == cidr and set(block["except"]) == expected, name
for name, cidr, expected in (
    ("allow-transfer-https-ipv4", "0.0.0.0/0", transfer_ipv4),
    ("allow-transfer-https-ipv6", "::/0", transfer_ipv6),
):
    policy = one(name, "neha-workers")
    block = policy["spec"]["egress"][0]["to"][0]["ipBlock"]
    assert block["cidr"] == cidr and set(block["except"]) == expected, name
    assert policy["spec"]["egress"][0]["ports"] == [
        {"protocol": "TCP", "port": 443}
    ], name
ingress = one("allow-workers", "neha-system")
peer = ingress["spec"]["ingress"][0]["from"][0]
assert peer["namespaceSelector"]["matchLabels"] == {
    "kubernetes.io/metadata.name": "neha-workers"
}
assert peer["podSelector"] == regular
assert ingress["spec"]["ingress"][0]["ports"] == [
    {"protocol": "TCP", "port": 7337}
]
space = next(
    document
    for document in documents
    if document["kind"] == "Deployment"
    and document["metadata"]["name"] == "neha-space"
)
space_env = {
    entry["name"]: entry.get("value", "")
    for entry in space["spec"]["template"]["spec"]["containers"][0]["env"]
}
assert space_env["NEHA_COMPUTE_POOL"] == "default"
assert space_env["NEHA_COMPUTE_POOLS"] == "default"
assert "NEHA_COMPUTE_POOL_GATEWAYS" not in space_env
assert "NEHA_GATEWAY_POOL_ONLY" not in space_env
print(
    "Kind network policies valid: regular and transfer selectors, TCP 443 "
    "object-store egress, the special-range exclusions, and the default "
    "compute pool are intact."
)
PY

echo "==> apply Kind overlay"
k apply -k "$root/overlays/kind" | tee "$evidence/supervisor-contract/apply.txt"
write_apiserver_policy "$api_service_ip" "$run_tmp/apiserver-policy.yaml"
printf 'api_service=%s:443\ncontrol_plane=%s:%s\n' \
  "$api_service_ip" "$control_plane_ip" "$control_plane_port" \
  | tee "$evidence/network-policy/control-plane.txt"
if [[ ${RESTART_DEPLOYMENTS:-1} == 1 ]]; then
  k -n neha-system rollout restart deployment/neha-space deployment/neha-supervisor
fi
k -n neha-system rollout status deployment/neha-postgres --timeout=180s
k -n neha-system rollout status deployment/neha-supervisor --timeout=180s
k -n neha-system rollout status deployment/neha-space --timeout=180s

check_verb() {
  local resource=$1
  local verb=$2
  local expected=$3
  local answer
  answer=$(k auth can-i "$verb" "$resource" -n neha-workers \
    --as=system:serviceaccount:neha-system:neha-supervisor || true)
  printf '%s %s %s\n' "$resource" "$verb" "$answer" \
    | tee -a "$evidence/supervisor-contract/rbac.txt"
  [[ "$answer" == "$expected" ]]
}

echo "==> Supervisor RBAC"
: > "$evidence/supervisor-contract/rbac.txt"
for resource in configmaps persistentvolumeclaims secrets pods jobs; do
  case "$resource" in
    configmaps) allowed="create get list patch watch" ;;
    persistentvolumeclaims) allowed="create delete get list patch watch" ;;
    secrets) allowed="create delete get list patch" ;;
    pods|jobs) allowed="create delete get list watch" ;;
  esac
  for verb in create delete get list patch update watch deletecollection; do
    expected=no
    if [[ " $allowed " == *" $verb "* ]]; then
      expected=yes
    fi
    check_verb "$resource" "$verb" "$expected"
  done
done
for forbidden in "create deployments -n neha-workers" "create pods -n neha-system" "create clusterroles"; do
  answer=$(k auth can-i $forbidden --as=system:serviceaccount:neha-system:neha-supervisor || true)
  printf '%s %s\n' "$forbidden" "$answer" | tee -a "$evidence/supervisor-contract/rbac.txt"
  [[ "$answer" == no ]]
done

k get namespaces,pods,deployments,services,pvc,networkpolicies -A -o wide \
  | tee "$evidence/supervisor-contract/initial-get.txt" > /dev/null

k -n neha-system port-forward service/neha-supervisor "$supervisor_port:8787" \
  > "$evidence/supervisor-contract/supervisor-port-forward.log" 2>&1 &
supervisor_pid=$!
k -n neha-system port-forward service/neha-space "$space_port:7337" \
  > "$evidence/supervisor-contract/space-port-forward.log" 2>&1 &
space_pid=$!

for attempt in $(seq 1 60); do
  if curl -fsS "$supervisor_url/healthz" > /dev/null \
    && curl -fsS -H 'Host: neha.local' "$space_url/healthz" > /dev/null; then
    break
  fi
  sleep 1
done
curl -fsS "$supervisor_url/healthz" | tee "$evidence/supervisor-contract/supervisor-healthz.json"
curl -fsS -H 'Host: neha.local' "$space_url/healthz" \
  | tee "$evidence/supervisor-contract/space-healthz.txt"

space_id=$(python3 -c 'import uuid; print(uuid.uuid4())')
computer_id=$(python3 -c 'import uuid; print(uuid.uuid4())')
printf 'space_id=%s\ncomputer_id=%s\n' "$space_id" "$computer_id" \
  | tee "$evidence/supervisor-contract/ids.txt"

echo "==> Supervisor create"
curl --fail-with-body -sS -X POST "$supervisor_url/v1/workers" \
  -H "Authorization: Bearer $token" \
  -H 'X-Neha-Epoch: 1' \
  -H 'Content-Type: application/json' \
  --data "$(python3 - "$space_id" "$computer_id" <<'PY'
import json
import sys
space_id, computer_id = sys.argv[1:]
print(json.dumps({
    "computer": computer_id,
    "space_id": space_id,
    "workspace": f"spaces/{space_id}/workspaces/{computer_id}",
    "public_host": "smoke.neha.local",
    "token": "smoke-worker-token",
    "image": "neha-worker:dev",
}))
PY
)" | tee "$evidence/supervisor-contract/create.json"

echo "==> Supervisor start"
curl -fsS -X POST "$supervisor_url/v1/workers/$computer_id/start?space_id=$space_id" \
  -H "Authorization: Bearer $token" -H 'X-Neha-Epoch: 1' -o /dev/null
k -n neha-workers wait --for=condition=PodScheduled pod/"neha-worker-$computer_id" --timeout=120s
k -n neha-workers get pod "neha-worker-$computer_id" -o yaml \
  | tee "$evidence/supervisor-contract/worker-pod.yaml" > /dev/null

echo "==> Supervisor stop"
curl -fsS -X POST "$supervisor_url/v1/workers/$computer_id/stop?space_id=$space_id" \
  -H "Authorization: Bearer $token" -H 'X-Neha-Epoch: 1' -o /dev/null
k -n neha-workers wait --for=delete pod/"neha-worker-$computer_id" --timeout=120s

echo "==> Supervisor reset"
curl -fsS -X POST "$supervisor_url/v1/workers/$computer_id/reset?space_id=$space_id" \
  -H "Authorization: Bearer $token" -H 'X-Neha-Epoch: 1' -o /dev/null
reset_state=
for attempt in $(seq 1 60); do
  reset_state=$(curl -fsS "$supervisor_url/v1/workers/$computer_id/reset?space_id=$space_id" \
    -H "Authorization: Bearer $token" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["state"])')
  [[ "$reset_state" == complete ]] && break
  [[ "$reset_state" == failed ]] && break
  sleep 1
done
printf '%s\n' "$reset_state" | tee "$evidence/supervisor-contract/reset-state.txt"
[[ "$reset_state" == complete ]]

echo "==> keep_data=true"
curl -fsS -X DELETE "$supervisor_url/v1/spaces/$space_id/workers?keep_data=true" \
  -H "Authorization: Bearer $token" -H 'X-Neha-Epoch: 1' -o /dev/null
k -n neha-workers get pvc "neha-ws-$computer_id" -o yaml \
  | tee "$evidence/supervisor-contract/retained-pvc.yaml" > /dev/null
secret_count=$(k -n neha-workers get secrets -l "neha.computer=$computer_id" -o json \
  | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["items"]))')
[[ "$secret_count" == 0 ]]

echo "==> keep_data=false"
curl -fsS -X DELETE "$supervisor_url/v1/spaces/$space_id/workers?keep_data=false" \
  -H "Authorization: Bearer $token" -H 'X-Neha-Epoch: 1' -o /dev/null
k -n neha-workers wait --for=delete pvc/"neha-ws-$computer_id" --timeout=120s
pvc_count=$(k -n neha-workers get pvc -l "neha.computer=$computer_id" -o json \
  | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["items"]))')
[[ "$pvc_count" == 0 ]]
k -n neha-workers get configmap "neha-space-epoch-$space_id" -o json \
  | tee "$evidence/supervisor-contract/purge-tombstone.json" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["data"]["neha.purged"] == "true"'
k -n neha-workers get pvc -o name | tee "$evidence/supervisor-contract/pvc-after-purge.txt"

echo "==> NetworkPolicy packet probes"
probe_pod="neha-netpol-$run_id"
cat > "$run_tmp/netpol-pod.yaml" <<YAML
apiVersion: v1
kind: Pod
metadata:
  name: $probe_pod
  namespace: neha-workers
  labels:
    neha.worker: "1"
spec:
  automountServiceAccountToken: false
  restartPolicy: Never
  terminationGracePeriodSeconds: 1
  securityContext:
    runAsNonRoot: true
    runAsUser: 10001
    runAsGroup: 10001
    seccompProfile:
      type: RuntimeDefault
  containers:
    - name: smoke
      image: neha-worker:dev
      imagePullPolicy: IfNotPresent
      command: ["sleep", "300"]
      securityContext:
        allowPrivilegeEscalation: false
        capabilities:
          drop: ["ALL"]
        privileged: false
        readOnlyRootFilesystem: true
YAML
k apply -f "$run_tmp/netpol-pod.yaml" > /dev/null
record_created pod neha-workers "$probe_pod"
k -n neha-workers wait --for=condition=Ready pod/"$probe_pod" --timeout=60s
{
  echo '== DNS allowed'
  k -n neha-workers exec pod/"$probe_pod" -- getent hosts neha-space.neha-system.svc.cluster.local
  echo '== Space 7337 allowed'
  k -n neha-workers exec pod/"$probe_pod" -- timeout 3 bash -c 'exec 3<>/dev/tcp/neha-space.neha-system.svc.cluster.local/7337'
  echo 'space_connect_exit=0'
  for target in "10.244.0.99/9999" "$control_plane_ip/$control_plane_port" "169.254.169.254/80"; do
    host=${target%/*}
    port=${target#*/}
    set +e
    k -n neha-workers exec pod/"$probe_pod" -- timeout 3 bash -c "exec 3<>/dev/tcp/$host/$port"
    status=$?
    set -e
    printf '%s exit=%s\n' "$target" "$status"
    [[ $status == 124 ]]
  done
  echo '== public 1.1.1.1:443 allowed'
  k -n neha-workers exec pod/"$probe_pod" -- timeout 5 bash -c 'exec 3<>/dev/tcp/1.1.1.1/443'
  echo 'public_connect_exit=0'
  echo '== Supervisor API Service allowed'
  k -n neha-system exec deployment/neha-supervisor -- timeout 3 bash -c "exec 3<>/dev/tcp/$api_service_ip/443"
  echo 'api_service_connect_exit=0'
  echo '== Supervisor control plane allowed'
  k -n neha-system exec deployment/neha-supervisor -- timeout 3 bash -c "exec 3<>/dev/tcp/$control_plane_ip/$control_plane_port"
  echo 'control_plane_connect_exit=0'
  echo '== Supervisor unrelated HTTPS denied'
  set +e
  k -n neha-system exec deployment/neha-supervisor -- timeout 3 bash -c 'exec 3<>/dev/tcp/1.1.1.1/443'
  status=$?
  set -e
  echo "supervisor_public_connect_exit=$status"
  [[ $status == 124 ]]
} 2>&1 | tee "$evidence/network-policy/probes.txt"

echo "==> NetworkPolicy transfer role probes"
transfer_probe_pod="neha-netpol-transfer-$run_id"
cat > "$run_tmp/netpol-transfer-pod.yaml" <<YAML
apiVersion: v1
kind: Pod
metadata:
  name: $transfer_probe_pod
  namespace: neha-workers
  labels:
    neha.worker: "1"
    neha.role: transfer
    neha.computer: smoke-transfer
    neha.space_id: $space_id
spec:
  automountServiceAccountToken: false
  restartPolicy: Never
  terminationGracePeriodSeconds: 1
  securityContext:
    runAsNonRoot: true
    runAsUser: 10001
    runAsGroup: 10001
    seccompProfile:
      type: RuntimeDefault
  containers:
    - name: smoke-transfer
      image: neha-worker:dev
      imagePullPolicy: IfNotPresent
      command: ["sleep", "300"]
      securityContext:
        allowPrivilegeEscalation: false
        capabilities:
          drop: ["ALL"]
        privileged: false
        readOnlyRootFilesystem: true
YAML
k apply -f "$run_tmp/netpol-transfer-pod.yaml" > /dev/null
record_created pod neha-workers "$transfer_probe_pod"
k -n neha-workers wait --for=condition=Ready pod/"$transfer_probe_pod" --timeout=60s
{
  echo '== transfer DNS allowed'
  k -n neha-workers exec pod/"$transfer_probe_pod" -- getent hosts neha-space.neha-system.svc.cluster.local
  echo '== transfer public 1.1.1.1:443 allowed'
  k -n neha-workers exec pod/"$transfer_probe_pod" -- timeout 5 bash -c 'exec 3<>/dev/tcp/1.1.1.1/443'
  echo 'transfer_https_connect_exit=0'
  for target in "neha-space.neha-system.svc.cluster.local/7337" "1.1.1.1/80" "169.254.169.254/443" "10.244.0.99/443"; do
    host=${target%/*}
    port=${target#*/}
    set +e
    k -n neha-workers exec pod/"$transfer_probe_pod" -- timeout 3 bash -c "exec 3<>/dev/tcp/$host/$port"
    status=$?
    set -e
    printf 'transfer %s exit=%s\n' "$target" "$status"
    [[ $status == 124 ]]
  done
} 2>&1 | tee "$evidence/network-policy/transfer-probes.txt"

model_pod="neha-smoke-model-$run_id"
model_service="neha-smoke-model-$run_id"
model_policy="allow-space-to-model-$run_id"
model_ingress_policy="allow-model-from-space-$run_id"
model_host="$model_service.neha-system.svc.cluster.local"
cli_pod="neha-smoke-cli-$run_id"
cli_service="neha-smoke-http-$run_id"
cat > "$run_tmp/model-pod.yaml" <<YAML
apiVersion: v1
kind: Pod
metadata:
  name: $model_pod
  namespace: neha-system
  labels:
    app.kubernetes.io/name: neha-smoke-model
    neha.smoke/run: "$run_id"
spec:
  automountServiceAccountToken: false
  restartPolicy: Never
  terminationGracePeriodSeconds: 1
  securityContext:
    runAsNonRoot: true
    runAsUser: 10001
    runAsGroup: 10001
    seccompProfile:
      type: RuntimeDefault
  containers:
    - name: model
      image: neha-smoke-model:dev
      imagePullPolicy: IfNotPresent
      ports:
        - name: http
          containerPort: 8080
      securityContext:
        allowPrivilegeEscalation: false
        capabilities:
          drop: ["ALL"]
        privileged: false
        readOnlyRootFilesystem: true
YAML
cat > "$run_tmp/model-service.yaml" <<YAML
apiVersion: v1
kind: Service
metadata:
  name: $model_service
  namespace: neha-system
spec:
  selector:
    app.kubernetes.io/name: neha-smoke-model
    neha.smoke/run: "$run_id"
  ports:
    - name: http
      port: 8080
      targetPort: http
YAML
cat > "$run_tmp/model-egress-policy.yaml" <<YAML
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: $model_policy
  namespace: neha-system
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: neha-space
  policyTypes: ["Egress"]
  egress:
    - to:
        - podSelector:
            matchLabels:
              app.kubernetes.io/name: neha-smoke-model
              neha.smoke/run: "$run_id"
      ports:
        - protocol: TCP
          port: 8080
YAML
cat > "$run_tmp/model-ingress-policy.yaml" <<YAML
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: $model_ingress_policy
  namespace: neha-system
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: neha-smoke-model
      neha.smoke/run: "$run_id"
  policyTypes: ["Ingress"]
  ingress:
    - from:
        - podSelector:
            matchLabels:
              app.kubernetes.io/name: neha-space
      ports:
        - protocol: TCP
          port: 8080
YAML
k apply -f "$run_tmp/model-pod.yaml" > /dev/null
record_created pod neha-system "$model_pod"
k apply -f "$run_tmp/model-service.yaml" > /dev/null
record_created service neha-system "$model_service"
k apply -f "$run_tmp/model-egress-policy.yaml" > /dev/null
record_created networkpolicy neha-system "$model_policy"
k apply -f "$run_tmp/model-ingress-policy.yaml" > /dev/null
record_created networkpolicy neha-system "$model_ingress_policy"
k -n neha-system wait --for=condition=Ready pod/"$model_pod" --timeout=60s

product_stage() {
  local root_headers="$run_tmp/root.headers"
  local root_cookie=
  local setup_token=
  local space_address=
  local space_host=
  local space_cookie=
  local session_token=
  local bot_id=
  local computer_id=
  local chat_id=
  local epoch=
  local space_ip=
  local endpoint=

  echo "==> Space host setup"
  setup_token=$(k -n neha-system logs deployment/neha-space --tail=100 2>/dev/null | python3 -c '
import re
import sys
text = sys.stdin.read()
match = re.search(r"Setup: http[^\s]+#([A-Za-z0-9_-]+)", text)
print(match.group(1) if match else "")
')
  if [[ -n "$setup_token" ]]; then
    curl -fsS -D "$root_headers" \
      -H 'Host: neha.local' -H 'Origin: https://neha.local' \
      -H 'Content-Type: application/json' \
      --data "$(python3 - "$setup_token" <<'PY'
import json
import sys
print(json.dumps({
    "token": sys.argv[1],
    "email": "smoke@example.com",
    "display_name": "Smoke Operator",
    "password": "smoke-password-123",
}))
PY
)" "$space_url/api/host/setup" | tee "$evidence/e2e-preview-product/setup.json"
  else
    curl -fsS -D "$root_headers" \
      -H 'Host: neha.local' -H 'Origin: https://neha.local' \
      -H 'Content-Type: application/json' \
      --data '{"email":"smoke@example.com","password":"smoke-password-123"}' \
      "$space_url/api/host/login" | tee "$evidence/e2e-preview-product/login.json"
  fi
  root_cookie=$(python3 - "$root_headers" <<'PY'
import sys
for line in open(sys.argv[1], encoding="utf-8"):
    if line.lower().startswith("set-cookie:"):
        print(line.split(":", 1)[1].strip().split(";", 1)[0])
        break
else:
    raise SystemExit("no root session header")
PY
  )
  curl -fsS -H "Cookie: $root_cookie" -H 'Host: neha.local' \
    "$space_url/api/host/config" | python3 -c '
import json
import sys
config = json.load(sys.stdin)
assert config["require_email"] is True
assert config["address_mode"] == "single_origin"
'

  echo "==> select default Space"
  curl -fsS -H "Cookie: $root_cookie" \
    -H 'Host: neha.local' -H 'Origin: https://neha.local' \
    "$space_url/api/host/spaces" | tee "$evidence/e2e-preview-product/spaces.json"
  space_id=$(python3 - "$evidence/e2e-preview-product/spaces.json" <<'PY'
import json
import sys
spaces = json.load(open(sys.argv[1]))["spaces"]
print(next(space["id"] for space in spaces if space["address"] == "default"))
PY
  )
  space_address="default"
  space_host="neha.local"

  enter_space() {
    curl -fsS -H "Cookie: $root_cookie" \
      -H 'Host: neha.local' -H 'Origin: https://neha.local' \
      -X POST "$space_url/api/host/spaces/$space_id/enter" > "$run_tmp/enter-space.json"
    printf '{"url":"[REDACTED]"}\n' > "$evidence/e2e-preview-product/enter-space.json"
    space_cookie="$root_cookie"
    session_token=${space_cookie#*=}
    curl -fsS -H "Cookie: $space_cookie" -H "Host: $space_host" "$space_url/api/me" \
      | tee "$evidence/e2e-preview-product/space-me.json"
  }

  enter_space

  echo "==> create CLI Pod"
  k create namespace ingress-nginx --dry-run=client -o yaml | k apply -f - > /dev/null
  k -n neha-system expose deployment/neha-space --name="$cli_service" \
    --port=80 --target-port=http --dry-run=client -o yaml | k apply -f - > /dev/null
  record_created service neha-system "$cli_service"
  for attempt in $(seq 1 60); do
    endpoint=$(k -n neha-system get endpoints "$cli_service" \
      -o jsonpath='{.subsets[0].addresses[0].ip}' 2>/dev/null || true)
    [[ -n "$endpoint" ]] && break
    sleep 0.2
  done
  [[ -n "$endpoint" ]]
  space_ip=$(k -n neha-system get service "$cli_service" -o jsonpath='{.spec.clusterIP}')
  k -n ingress-nginx run "$cli_pod" \
    --image=neha-space:dev --image-pull-policy=IfNotPresent \
    --labels=app.kubernetes.io/name=ingress-nginx --restart=Never \
    --overrides="{\"spec\":{\"terminationGracePeriodSeconds\":1,\"hostAliases\":[{\"ip\":\"$space_ip\",\"hostnames\":[\"$space_host\"]}]}}" \
    --command -- sleep infinity > /dev/null
  record_created pod ingress-nginx "$cli_pod"
  k -n ingress-nginx wait --for=condition=Ready pod/"$cli_pod" --timeout=120s

  write_credential() {
    curl -fsS -H "Cookie: $root_cookie" -H 'Host: neha.local' \
      "$space_url/api/host/me" > "$evidence/e2e-preview-product/host-me.json"
    python3 - "$session_token" "$evidence/e2e-preview-product/host-me.json" "$evidence/e2e-preview-product/space-me.json" "$space_id" "$space_address" <<'PY' \
      | k -n ingress-nginx exec -i pod/"$cli_pod" -- sh -c 'cat > /tmp/neha-smoke-credential.json'
import json
import sys
token, host_path, space_path, space_id, address = sys.argv[1:]
account = json.load(open(host_path))
me = json.load(open(space_path))
print(json.dumps({
    "version": 1,
    "kind": "host",
    "url": "http://neha.local",
    "token": token,
    "account": {
        "id": account["id"],
        "email": account.get("email"),
        "display_name": account["display_name"],
        "is_operator": account.get("is_operator", True),
    },
    "space_id": space_id,
    "spaces": [{
        "id": space_id,
        "address": address,
        "name": "Default",
        "url": "http://neha.local",
        "role": me.get("role", "owner"),
        "local_user_id": me.get("account", me)["id"],
    }],
}))
PY
  }

  cli() {
    k -n ingress-nginx exec pod/"$cli_pod" -- \
      env NEHA_CREDENTIAL=/tmp/neha-smoke-credential.json NEHA_LOG=error NEHA_PROVIDER_KEY=smoke-key \
      neha "$@"
  }

  write_credential
  for attempt in $(seq 1 30); do
    if k -n ingress-nginx exec pod/"$cli_pod" -- \
      timeout 3 bash -c 'exec 3<>/dev/tcp/$1/80' _ "$space_host" >/dev/null 2>&1; then
      break
    fi
    sleep 0.5
  done
  k -n ingress-nginx exec pod/"$cli_pod" -- \
    timeout 3 bash -c 'exec 3<>/dev/tcp/$1/80' _ "$space_host"

  echo "==> create Bot"
  cli bot create Smoke --computer hosted | tee "$evidence/e2e-preview-product/bot-create.txt"
  bot_id=$(python3 - "$evidence/e2e-preview-product/bot-create.txt" <<'PY'
import re
import sys
text = open(sys.argv[1], encoding="utf-8").read()
match = re.search(r"Created Bot\s+([0-9a-f-]{36})", text)
if not match:
    raise SystemExit("Bot create did not report a Bot")
print(match.group(1))
PY
)
  computer_id=$(python3 - "$evidence/e2e-preview-product/bot-create.txt" <<'PY'
import re
import sys
text = open(sys.argv[1], encoding="utf-8").read()
match = re.search(r"Computer:\s*([0-9a-f-]{36})", text)
if not match:
    raise SystemExit("Bot create did not report a Computer")
print(match.group(1))
PY
)
  printf 'bot_id=%s\ncomputer_id=%s\n' "$bot_id" "$computer_id" \
    | tee "$evidence/e2e-preview-product/ids.txt"

  echo "==> connect smoke Model Provider"
  local smoke_provider_id smoke_model_id
  cli provider add \
    --base-url "http://$model_host:8080/v1" \
    --protocol chat-completions \
    --model smoke-model \
    --default-model smoke-model \
    | tee "$evidence/e2e-preview-product/provider-add.txt"
  smoke_provider_id=$(python3 - "$evidence/e2e-preview-product/provider-add.txt" <<'PY'
import re
import sys
text = open(sys.argv[1], encoding="utf-8").read()
match = re.search(r"Connected Provider\s+([0-9a-f-]{36})", text)
if not match:
    raise SystemExit("Provider add did not report a Provider")
print(match.group(1))
PY
)
  cli model list --json | tee "$evidence/e2e-preview-product/model-list.json"
  smoke_model_id=$(python3 - "$evidence/e2e-preview-product/model-list.json" "$smoke_provider_id" <<'PY'
import json
import sys
models = json.load(open(sys.argv[1], encoding="utf-8"))
provider, name = sys.argv[2], "smoke-model"
matches = [model["id"] for model in models if model.get("provider") == provider and model.get("name") == name]
if len(matches) != 1:
    raise SystemExit(f"expected one {name} Model for Provider {provider}, found {matches}")
print(matches[0])
PY
)
  cli model set "$smoke_model_id" --context-limit 8192 --max-output 1024 \
    | tee "$evidence/e2e-preview-product/model-set.txt"

  send_shell() {
    local label=$1
    local expected=$2
    local command=$3
    local output="$evidence/e2e-preview-product/run-$label.txt"
    local run_id=
    local approval_id=
    local view=
    local status=
    cli chat send --bot "$bot_id" --no-wait "SMOKE_SHELL: $command" \
      | tee "$evidence/e2e-preview-product/send-$label.txt"
    run_id=$(python3 - "$evidence/e2e-preview-product/send-$label.txt" <<'PY'
import re
import sys
text = open(sys.argv[1], encoding="utf-8").read()
match = re.search(r"run\s+([0-9a-f-]{36})", text)
if not match:
    raise SystemExit("Message send did not report a Run")
print(match.group(1))
PY
)
    for attempt in $(seq 1 90); do
      view=$(cli run show "$run_id" 2>&1 || true)
      status=$(python3 - "$view" <<'PY'
import re
import sys
match = re.search(r"^Run\s+[0-9a-f-]{36}:\s*(\w+)", sys.argv[1], re.M)
print(match.group(1) if match else "unknown")
PY
)
      if [[ "$status" == waiting ]]; then
        approval_id=$(python3 - "$view" <<'PY'
import re
import sys
match = re.search(r"approval\s+([0-9a-f-]{36})", sys.argv[1])
print(match.group(1) if match else "")
PY
)
        if [[ -n "$approval_id" ]]; then
          cli approval allow "$approval_id" --always \
            | tee "$evidence/e2e-preview-product/approval-$label.txt"
        fi
      elif [[ "$status" == succeeded ]]; then
        printf '%s\n' "$view" | tee "$output"
        grep -Fq "$expected" "$output"
        return 0
      elif [[ "$status" == failed || "$status" == stopped || "$status" == cancelled ]]; then
        printf '%s\n' "$view" | tee "$output"
        return 1
      fi
      sleep 1
    done
    printf '%s\n' "$view" | tee "$output"
    return 1
  }

  send_shell product-shell-ok product-shell-ok \
    "mkdir -p /workspace/smoke && printf 'product-shell-ok\n' > /workspace/smoke/proof.txt && cat /workspace/smoke/proof.txt"

  echo "==> wait for Space to stop the idle Worker"
  k -n neha-workers wait --for=delete pod/"neha-worker-$computer_id" --timeout=60s

  echo "==> reset through Space"
  cli computer reset "$computer_id" | tee "$evidence/e2e-preview-product/reset.txt"

  send_shell reset-proof-ok reset-proof-ok \
    "test ! -e /workspace/smoke/proof.txt && mkdir -p /workspace/smoke && printf 'reset-proof-ok\n' > /workspace/smoke/proof.txt && cat /workspace/smoke/proof.txt"

  if [[ "$space_address" != "default" ]]; then
  echo "==> soft delete keeps PVC"
  curl -fsS -H "Cookie: $root_cookie" \
    -H 'Host: neha.local' -H 'Origin: https://neha.local' \
    -H 'Content-Type: application/json' --data '{"name":"K8s Smoke"}' -X POST \
    "$space_url/api/host/spaces/$space_id/delete" -o /dev/null
  k -n neha-workers get pvc "neha-ws-$computer_id" -o yaml \
    | tee "$evidence/e2e-preview-product/retained-pvc.yaml" > /dev/null
  secret_count=$(k -n neha-workers get secrets -l "neha.computer=$computer_id" -o json \
    | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["items"]))')
  [[ "$secret_count" == 0 ]]

  echo "==> restore and re-enter"
  curl -fsS -H "Cookie: $root_cookie" \
    -H 'Host: neha.local' -H 'Origin: https://neha.local' \
    -H 'Content-Type: application/json' --data '{}' -X POST \
    "$space_url/api/host/admin/spaces/$space_id/restore" \
    | tee "$evidence/e2e-preview-product/restore.json"
  enter_space
  write_credential

  send_shell restored-proof-ok reset-proof-ok "cat /workspace/smoke/proof.txt"

  echo "==> delete again and purge Worker storage explicitly"
  curl -fsS -H "Cookie: $root_cookie" \
    -H 'Host: neha.local' -H 'Origin: https://neha.local' \
    -H 'Content-Type: application/json' --data '{"name":"K8s Smoke"}' -X POST \
    "$space_url/api/host/spaces/$space_id/delete" -o /dev/null
  epoch=$(k -n neha-workers get configmap "neha-space-epoch-$space_id" -o jsonpath='{.data.neha\.epoch}')
  curl -fsS -X DELETE "$supervisor_url/v1/spaces/$space_id/workers?keep_data=false" \
    -H "Authorization: Bearer $token" -H "X-Neha-Epoch: $epoch" -o /dev/null
  k -n neha-workers wait --for=delete pvc/"neha-ws-$computer_id" --timeout=120s
  pvc_count=$(k -n neha-workers get pvc -l "neha.computer=$computer_id" -o json \
    | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["items"]))')
  [[ "$pvc_count" == 0 ]]
  k -n neha-workers get configmap "neha-space-epoch-$space_id" -o json \
    | tee "$evidence/e2e-preview-product/purge-tombstone.json" \
    | python3 -c 'import json,sys; assert json.load(sys.stdin)["data"]["neha.purged"] == "true"'
  printf 'Purge used an explicit Supervisor keep_data=false call after soft delete; the seven-day timer was not fast-forwarded.\n' \
    | tee "$evidence/e2e-preview-product/purge-mode.txt"
  fi
}

echo "==> product path"
set +e
(
  set -e
  trap 'cleanup_cli || exit 1' EXIT
  product_stage
)
product_status=$?
set -e
if [[ $product_status == 0 ]]; then
  echo "Product path passed." | tee "$evidence/e2e-preview-product/result.txt"
else
  echo "Product path failed with status $product_status." \
    | tee "$evidence/blocked-on-t1-3/result.txt"
  k -n neha-system logs deployment/neha-space --tail=300 \
    | tee "$evidence/blocked-on-t1-3/space.log" > /dev/null
  k -n neha-system logs deployment/neha-supervisor --tail=300 \
    | tee "$evidence/blocked-on-t1-3/supervisor.log" > /dev/null
  k -n neha-workers get pods,pvc,secrets,configmaps,jobs -o wide \
    | tee "$evidence/blocked-on-t1-3/resources.txt" > /dev/null
  exit "$product_status"
fi

k -n neha-system logs deployment/neha-space --tail=300 \
  | tee "$evidence/e2e-preview-product/space.log" > /dev/null
k -n neha-system logs deployment/neha-supervisor --tail=300 \
  | tee "$evidence/e2e-preview-product/supervisor.log" > /dev/null
echo "Kubernetes smoke passed."
