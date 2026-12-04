#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/neha-smoke-safety.XXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp/bin"

cat > "$tmp/bin/kind" <<'SH'
#!/usr/bin/env bash
printf 'kind %s\n' "$*" >> "$CALL_LOG"
case "$*" in
  "get clusters")
    if [[ ${MOCK_CLUSTER_EXISTS:-0} == 1 ]]; then
      printf 'neha-t3-2\n'
    fi
    exit 0
    ;;
  "create cluster"*)
    exit 1
    ;;
  "export kubeconfig"*)
    if [[ ${MOCK_KIND_PREFLIGHT:-0} == 1 ]]; then
      exit 0
    fi
    exit 1
    ;;
esac
exit 1
SH

cat > "$tmp/bin/kubectl" <<'SH'
#!/usr/bin/env bash
printf 'kubectl %s\n' "$*" >> "$CALL_LOG"
if [[ ${MOCK_KUBECTL_MODE:-} == preflight ]]; then
  case "$*" in
    *"config current-context") printf 'kind-neha-t3-2\n' ;;
    *"wait --for=condition=Ready node"*) exit 0 ;;
    *"get service kubernetes"*) printf '%s\n' "$MOCK_API_SERVICE_IP" ;;
    *"get endpointslices.discovery.k8s.io"*) printf '%s\n' "$MOCK_ENDPOINT_JSON" ;;
    *"get pods,services,networkpolicies -A -o json"*) printf '{"items":[]}\n' ;;
    *"apply "*) echo "unexpected apply during preflight" >&2; exit 90 ;;
    *) exit 1 ;;
  esac
  exit 0
fi
exit 1
SH

cat > "$tmp/bin/docker" <<'SH'
#!/usr/bin/env bash
printf 'docker %s\n' "$*" >> "$CALL_LOG"
exit 0
SH
chmod +x "$tmp/bin/kind" "$tmp/bin/kubectl" "$tmp/bin/docker"

run_case() {
  local name=$1
  local exists=$2
  local log="$tmp/$name.calls"
  local evidence="$tmp/$name-evidence"
  : > "$log"
  set +e
  CALL_LOG="$log" MOCK_CLUSTER_EXISTS="$exists" \
    PATH="$tmp/bin:$PATH" KIND="$tmp/bin/kind" KUBECTL="$tmp/bin/kubectl" \
    DOCKER="$tmp/bin/docker" EVIDENCE_DIR="$evidence" SKIP_BUILD=1 \
    bash "$root/smoke.sh" > "$tmp/$name.out" 2>&1
  local status=$?
  set -e
  if [[ $status == 0 ]]; then
    echo "$name: smoke unexpectedly succeeded" >&2
    exit 1
  fi
  if grep -q '^kubectl ' "$log"; then
    echo "$name: kubectl was called before a cluster was ready" >&2
    cat "$log" >&2
    exit 1
  fi
  echo "$name: no kubectl calls"
}

run_case create-failure 0
run_case select-failure 1

# shellcheck source=../smoke/cleanup.sh
source "$root/smoke/cleanup.sh"

cleanup_case() {
  local name=$1
  local failure=$2
  local log="$tmp/$name.calls"
  local manifest="$tmp/$name.created"
  : > "$log"
  : > "$manifest"
  CALL_LOG="$log"
  CREATED_MANIFEST="$manifest"
  cli_pod="neha-smoke-cli-$name"
  cli_service="neha-smoke-http-$name"
  k() {
    printf 'delete %s\n' "$*" >> "$CALL_LOG"
  }
  set +e
  (
    set -e
    trap cleanup_cli EXIT
    record_created pod neha-system "neha-smoke-model-$name"
    record_created service neha-system "neha-smoke-model-$name"
    record_created networkpolicy neha-system "allow-space-to-model-$name"
    record_created networkpolicy neha-system "allow-model-from-space-$name"
    record_created service neha-system "$cli_service"
    record_created pod ingress-nginx "$cli_pod"
    if [[ "$failure" == 1 ]]; then
      exit 1
    fi
  )
  local status=$?
  set -e
  if [[ "$failure" == 1 && $status == 0 ]]; then
    echo "$name: failure case unexpectedly succeeded" >&2
    exit 1
  fi
  cleanup_created
  local expected=6
  if [[ "$failure" == 1 ]]; then
    expected=6
  fi
  local actual
  actual=$(grep -c '^delete ' "$log" || true)
  if [[ "$actual" != "$expected" ]]; then
    echo "$name: expected $expected deletes, got $actual" >&2
    cat "$log" >&2
    exit 1
  fi
  if grep -Ev "^delete .*${name}" "$log"; then
    echo "$name: unexpected delete target" >&2
    exit 1
  fi
  if [[ -s "$manifest" ]]; then
    echo "$name: created manifest was not drained" >&2
    cat "$manifest" >&2
    exit 1
  fi
  echo "$name: all created resources deleted"
}

cleanup_case product-success 0
cleanup_case product-failure 1

(
  CALL_LOG="$tmp/delete-failure.calls"
  CREATED_MANIFEST="$tmp/delete-failure.created"
  : > "$CALL_LOG"
  : > "$CREATED_MANIFEST"
  k() {
    return 1
  }
  record_created pod neha-workers neha-netpol-delete-failure
  if cleanup_created; then
    echo "delete-failure: cleanup reported success after a failed delete" >&2
    exit 1
  fi
  manifest_has pod neha-workers neha-netpol-delete-failure
)
echo "delete-failure: failed delete remains queued"

# shellcheck source=../smoke/control-plane.sh
source "$root/smoke/control-plane.sh"

control_plane_case() {
  local name=$1
  local api_service_ip=$2
  local endpoint_json=$3
  local expected_reason=$4
  local log="$tmp/$name.calls"
  local output="$tmp/$name.policy.yaml"
  local error="$tmp/$name.err"
  : > "$log"
  CALL_LOG="$log"
  k() {
    printf 'kubectl %s\n' "$*" >> "$CALL_LOG"
  }
  set +e
  configure_apiserver_policy "$api_service_ip" "$endpoint_json" "$output" 2> "$error"
  local status=$?
  set -e
  if [[ $status == 0 ]]; then
    echo "$name: invalid control plane was accepted" >&2
    exit 1
  fi
  if [[ -e "$output" ]]; then
    echo "$name: policy was generated before validation failed" >&2
    exit 1
  fi
  if [[ -s "$log" ]]; then
    echo "$name: kubectl was called before validation failed" >&2
    cat "$log" >&2
    exit 1
  fi
  grep -Fq "$expected_reason" "$error"
  echo "$name: rejected before policy generation or apply"
}

ipv4_endpoint='{"items":[{"addressType":"IPv4","endpoints":[{"addresses":["192.0.2.10"],"conditions":{"ready":true}}],"ports":[{"protocol":"TCP","port":6443}]}]}'
ipv6_endpoint='{"items":[{"addressType":"IPv6","endpoints":[{"addresses":["2001:db8:1::7"],"conditions":{"ready":true}}],"ports":[{"protocol":"TCP","port":6443}]}]}'
multi_endpoint='{"items":[{"addressType":"IPv4","endpoints":[{"addresses":["192.0.2.10"],"conditions":{"ready":true}},{"addresses":["192.0.2.11"],"conditions":{"ready":true}}],"ports":[{"protocol":"TCP","port":6443}]}]}'
not_ready_endpoint='{"items":[{"addressType":"IPv4","endpoints":[{"addresses":["192.0.2.10"],"conditions":{"ready":false}}],"ports":[{"protocol":"TCP","port":6443}]}]}'
control_plane_case control-plane-ipv6-service 2001:db8::1 "$ipv4_endpoint" "single IPv4 control plane"
control_plane_case control-plane-ipv6-endpoint 10.96.0.1 "$ipv6_endpoint" "single IPv4 control plane"
control_plane_case control-plane-multi-endpoint 10.96.0.1 "$multi_endpoint" "exactly one ready IPv4 control-plane endpoint"

log="$tmp/control-plane-ipv4.calls"
output="$tmp/control-plane-ipv4.policy.yaml"
: > "$log"
CALL_LOG="$log"
k() {
  printf 'kubectl %s\n' "$*" >> "$CALL_LOG"
}
configure_apiserver_policy 10.96.0.1 "$ipv4_endpoint" "$output"
cat > "$tmp/control-plane-ipv4.expected.yaml" <<'YAML'
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: allow-supervisor-apiserver
  namespace: neha-system
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: neha-supervisor-k8s
  policyTypes: ["Egress"]
  egress:
    - to:
        - ipBlock:
            cidr: 10.96.0.1/32
      ports:
        - protocol: TCP
          port: 443
    - to:
        - ipBlock:
            cidr: 192.0.2.10/32
      ports:
        - protocol: TCP
          port: 6443
YAML
diff -u "$tmp/control-plane-ipv4.expected.yaml" "$output"
[[ $(grep -c '^kubectl apply -f ' "$log") == 1 ]]
echo "control-plane-ipv4: policy generated and applied once"

preflight_entry_case() {
  local name=$1
  local api_service_ip=$2
  local endpoint_json=$3
  local expected_reason=$4
  local log="$tmp/$name.calls"
  local evidence="$tmp/$name-evidence"
  : > "$log"
  set +e
  CALL_LOG="$log" MOCK_KUBECTL_MODE=preflight MOCK_KIND_PREFLIGHT=1 MOCK_CLUSTER_EXISTS=1 \
    MOCK_API_SERVICE_IP="$api_service_ip" MOCK_ENDPOINT_JSON="$endpoint_json" \
    PATH="$tmp/bin:$PATH" KIND="$tmp/bin/kind" KUBECTL="$tmp/bin/kubectl" \
    DOCKER="$tmp/bin/docker" EVIDENCE_DIR="$evidence" SKIP_BUILD=1 \
    SMOKE_PREFLIGHT_ONLY=1 bash "$root/smoke.sh" > "$tmp/$name.out" 2>&1
  local status=$?
  set -e
  if [[ $status == 0 ]]; then
    echo "$name: smoke entry accepted invalid topology" >&2
    exit 1
  fi
  if grep -q 'apply ' "$log"; then
    echo "$name: smoke entry applied resources before topology validation" >&2
    cat "$log" >&2
    exit 1
  fi
  grep -Fq 'get service kubernetes' "$log"
  grep -Fq 'get endpointslices.discovery.k8s.io' "$log"
  grep -Fq "$expected_reason" "$tmp/$name.out"
  echo "$name: smoke entry rejected before any apply"
}

preflight_entry_case preflight-entry-ipv6-service 2001:db8::1 "$ipv4_endpoint" "single IPv4 control plane"
preflight_entry_case preflight-entry-multi-endpoint 10.96.0.1 "$multi_endpoint" "exactly one ready IPv4 control-plane endpoint"
preflight_entry_case preflight-entry-not-ready 10.96.0.1 "$not_ready_endpoint" "exactly one ready IPv4 control-plane endpoint"

for invalid in 10.42.0.0/33 not-a-cidr; do
  safe_invalid=${invalid//\//_}
  log="$tmp/configure-$safe_invalid.calls"
  : > "$log"
  set +e
  CALL_LOG="$log" PATH="$tmp/bin:$PATH" KUBECTL="$tmp/bin/kubectl" \
    "$root/configure-production.sh" neha.test.example registry.test/neha \
    "$invalid" ops@test.example "$tmp/configure-invalid" > "$tmp/configure-$safe_invalid.out" 2>&1
  status=$?
  set -e
  if [[ $status == 0 ]]; then
    echo "configure-production accepted invalid CIDR $invalid" >&2
    exit 1
  fi
  if grep -q '^kubectl ' "$log"; then
    echo "configure-production called kubectl for invalid CIDR $invalid" >&2
    exit 1
  fi
  grep -qi 'network' "$tmp/configure-$safe_invalid.out"
done

log="$tmp/configure-repo.calls"
: > "$log"
set +e
CALL_LOG="$log" PATH="$tmp/bin:$PATH" KUBECTL="$tmp/bin/kubectl" \
  "$root/configure-production.sh" neha.test.example registry.test/neha \
  10.42.0.0/16 ops@test.example "$root/../forbidden-output" > "$tmp/configure-repo.out" 2>&1
status=$?
set -e
if [[ $status == 0 ]]; then
  echo "configure-production accepted an output inside the repository" >&2
  exit 1
fi
if grep -q '^kubectl ' "$log"; then
  echo "configure-production called kubectl for repository output" >&2
  exit 1
fi
grep -Fq 'outside the repository' "$tmp/configure-repo.out"
echo "configure-production rejects invalid CIDRs and repository output"
