#!/usr/bin/env bash

validate_control_plane() {
  local api_service_ip=$1
  local endpoint_json=$2
  local values
  if ! values=$(python3 - "$api_service_ip" "$endpoint_json" <<'PY'
import ipaddress
import json
import sys

api_service_ip, endpoint_json = sys.argv[1:]
try:
    api_address = ipaddress.ip_address(api_service_ip)
except ValueError:
    raise SystemExit(f"Kubernetes Service address is not an IP address: {api_service_ip}")
if api_address.version != 4:
    raise SystemExit(
        "Kubernetes smoke supports a single IPv4 control plane; "
        f"the Kubernetes Service uses {api_address}"
    )

try:
    slices = json.loads(endpoint_json)["items"]
except (KeyError, TypeError, json.JSONDecodeError) as error:
    raise SystemExit(f"Kubernetes Service EndpointSlice is invalid: {error}")
if not isinstance(slices, list):
    raise SystemExit("Kubernetes Service EndpointSlice items must be a list")

ready = []
for endpoint_slice in slices:
    for endpoint in endpoint_slice.get("endpoints", []):
        conditions = endpoint.get("conditions") or {}
        if conditions.get("ready") is True:
            ready.append((endpoint_slice, endpoint))

if len(ready) != 1:
    raise SystemExit(
        "Kubernetes smoke supports exactly one ready IPv4 control-plane endpoint; "
        f"found {len(ready)}"
    )

endpoint_slice, endpoint = ready[0]
addresses = endpoint.get("addresses") or []
if len(addresses) != 1:
    raise SystemExit(
        "Kubernetes smoke supports one address per control-plane endpoint; "
        f"found {len(addresses)}"
    )
try:
    control_plane_ip = ipaddress.ip_address(addresses[0])
except ValueError:
    raise SystemExit(f"control-plane endpoint is not an IP address: {addresses[0]}")
if control_plane_ip.version != 4:
    raise SystemExit(
        "Kubernetes smoke supports a single IPv4 control plane; "
        f"the control-plane endpoint uses {control_plane_ip}"
    )

ports = endpoint_slice.get("ports") or []
if len(ports) != 1:
    raise SystemExit(
        "Kubernetes smoke supports exactly one control-plane port; "
        f"found {len(ports)}"
    )
port = ports[0]
if port.get("protocol") != "TCP":
    raise SystemExit("Kubernetes smoke requires a TCP control-plane port")
port_number = port.get("port")
if not isinstance(port_number, int) or not 1 <= port_number <= 65535:
    raise SystemExit(f"control-plane port is invalid: {port_number}")

print(control_plane_ip)
print(port_number)
PY
); then
    return 1
  fi

  local values_array=()
  mapfile -t values_array <<< "$values"
  CONTROL_PLANE_IP=${values_array[0]}
  CONTROL_PLANE_PORT=${values_array[1]}
}

write_apiserver_policy() {
  local api_service_ip=$1
  local output_file=$2
  cat > "$output_file" <<YAML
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
            cidr: $api_service_ip/32
      ports:
        - protocol: TCP
          port: 443
    - to:
        - ipBlock:
            cidr: $CONTROL_PLANE_IP/32
      ports:
        - protocol: TCP
          port: $CONTROL_PLANE_PORT
YAML
  k apply -f "$output_file" > /dev/null
}

configure_apiserver_policy() {
  validate_control_plane "$1" "$2" || return 1
  write_apiserver_policy "$1" "$3"
}

preflight_control_plane() {
  local api_service_ip
  local endpoint_json
  api_service_ip=$(k -n default get service kubernetes -o jsonpath='{.spec.clusterIP}')
  endpoint_json=$(k get endpointslices.discovery.k8s.io -n default \
    -l kubernetes.io/service-name=kubernetes -o json)
  validate_control_plane "$api_service_ip" "$endpoint_json"
  API_SERVICE_IP=$api_service_ip
}
