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
space_image=neha-space:chaos-1
space_image_next=neha-space:chaos-2
worker_image=neha-worker:chaos-1
worker_image_next=neha-worker:chaos-2
supervisor_image=neha-supervisor-k8s:chaos
created_cluster=0
drained_node=
ws_pid=
http_pid=
lease_pid=
watch_pid=
delete_watch_pid=
port_forward_pid=
cluster_ready=0
single_space=${NEHA_CHAOS_SINGLE_SPACE:-0}
dry_run=${NEHA_CHAOS_DRY_RUN:-0}
chaos_domain=${NEHA_CHAOS_DOMAIN:-neha.example.com}
cli_pod=neha-chaos-cli
model_name=neha-chaos-model
credential_name=neha-chaos-credential
handover_budget_ms=${NEHA_CHAOS_HANDOVER_BUDGET_MS:-3000}
resume_budget_ms=${NEHA_CHAOS_RESUME_BUDGET_MS:-3000}
rollout_timeout=${NEHA_CHAOS_ROLLOUT_TIMEOUT:-600s}
run_timeout=${NEHA_CHAOS_RUN_TIMEOUT:-300}
foreground_model_ms=${NEHA_CHAOS_FOREGROUND_MODEL_MS:-45000}
edge_model_ms=${NEHA_CHAOS_EDGE_MODEL_MS:-20000}
unattended_action_seconds=${NEHA_CHAOS_UNATTENDED_ACTION_SECONDS:-60}
public_port=7337
quiet_space_id=
quiet_address=quiet
model_offset=0
model_pod=
round_label=
round_expected_edge=0
round_handover_required=1

if [[ $single_space != 0 && $single_space != 1 ]]; then
  echo "NEHA_CHAOS_SINGLE_SPACE must be 0 or 1" >&2
  exit 1
fi
if [[ $dry_run != 0 && $dry_run != 1 ]]; then
  echo "NEHA_CHAOS_DRY_RUN must be 0 or 1" >&2
  exit 1
fi
if [[ $dry_run != 1 && $single_space == 1 ]]; then
  echo "NEHA_CHAOS_SINGLE_SPACE=1 is unsupported for the live seamless-release gate:" >&2
  echo "the single-origin overlay serves one Space, so the unattended Run cannot be client-free." >&2
  echo "Use the multi-Space Cluster overlay for the live four-gate exercise; use" >&2
  echo "NEHA_CHAOS_DRY_RUN=1 NEHA_CHAOS_SINGLE_SPACE=1 to validate the single-Space manifests." >&2
  rmdir "$run_tmp" "$evidence" 2>/dev/null || true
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
  for pid in "$ws_pid" "$http_pid" "$lease_pid" "$watch_pid" "$delete_watch_pid" "$port_forward_pid"; do
    if [[ -n "$pid" ]]; then
      kill "$pid" 2>/dev/null || true
      pkill -TERM -P "$pid" 2>/dev/null || true
    fi
  done
  if [[ $cluster_ready == 1 ]]; then
    cleanup_cluster_resources
  fi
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

cleanup_cluster_resources() {
  # Best effort: a kept cluster must not keep the disposable harness Pods or
  # their network allowances behind.
  k -n neha-system delete pod "$cli_pod" --ignore-not-found --wait=false >/dev/null 2>&1 || true
  k -n neha-system delete deployment "$model_name" --ignore-not-found --wait=false >/dev/null 2>&1 || true
  k -n neha-system delete service "$model_name" --ignore-not-found --wait=false >/dev/null 2>&1 || true
  k -n neha-system delete configmap "$model_name" "$credential_name" \
    --ignore-not-found >/dev/null 2>&1 || true
  k -n neha-system delete networkpolicy \
    neha-chaos-model-egress neha-chaos-model-ingress \
    neha-chaos-cli-egress neha-chaos-cli-gateway-ingress \
    --ignore-not-found >/dev/null 2>&1 || true
}

sanitize_evidence() {
  python3 - "$evidence" <<'PY'
from pathlib import Path
import re
import sys

root = Path(sys.argv[1])
sensitive = re.compile(
    r"(?i)(set-cookie|authorization:|bearer |cookie\s*[:=]|"
    r"neha_host=|neha_space_|__auth\?code=|handoff.*code|"
    r"password|secret|kek|host-key|runtime-url|gateway-url|init-url|"
    r"(?:operator|supervisor|access|refresh|session|auth|api|device|setup|invit(?:ation|e)|csrf)[-_]?token|"
    r"(?<![a-z0-9_])['\"]?token['\"]?\s*[:=])"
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

# The seamless-release exercise starts four loads at once: an in-flight
# foreground Run (slow Model call, Hosted Computer Action, Bot CLI callback), a
# 200ms writer client, an unattended Run with no client, and continuous Control
# Plane, static-shell, and upload traffic. The three programs below run inside
# the disposable CLI Pod so they reach the Gateway Service directly and no
# `kubectl port-forward` restart can be mistaken for a client-visible gap.
write_harness_scripts() {
  cat > "$run_tmp/ws_client.py" <<'PY'
#!/usr/bin/env python3
"""Drive one browser-shaped WebSocket across Cluster rollouts and drains.

The client greets with the build's protocol version, subscribes from a cursor,
repeats an in-flight write under its original command id after a lost
connection, and records every 1012 close together with the time to hello plus
cursor resume. A `--probe-versions` run only checks the version window.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import random
import select
import socket
import struct
import time
import uuid
from pathlib import Path


class Framer:
    """Reads complete WebSocket frames out of a byte buffer."""

    def __init__(self, connection: socket.socket) -> None:
        self.connection = connection
        self.buffer = bytearray()

    def read(self, timeout: float) -> list[tuple[int, bytes]]:
        frames = self.take()
        if frames:
            return frames
        readable, _, _ = select.select([self.connection], [], [], timeout)
        if not readable:
            return []
        chunk = self.connection.recv(65_536)
        if not chunk:
            raise ConnectionError("the socket closed without a frame")
        self.buffer.extend(chunk)
        return self.take()

    def take(self) -> list[tuple[int, bytes]]:
        frames: list[tuple[int, bytes]] = []
        while len(self.buffer) >= 2:
            first, second = self.buffer[0], self.buffer[1]
            opcode = first & 0x0F
            length = second & 0x7F
            offset = 2
            if length == 126:
                if len(self.buffer) < 4:
                    break
                length = struct.unpack("!H", bytes(self.buffer[2:4]))[0]
                offset = 4
            elif length == 127:
                if len(self.buffer) < 10:
                    break
                length = struct.unpack("!Q", bytes(self.buffer[2:10]))[0]
                offset = 10
            masked = bool(second & 0x80)
            payload_offset = offset + (4 if masked else 0)
            if len(self.buffer) < payload_offset + length:
                break
            payload = bytes(self.buffer[payload_offset : payload_offset + length])
            if masked:
                mask = self.buffer[offset : offset + 4]
                payload = bytes(
                    byte ^ mask[index % 4] for index, byte in enumerate(payload)
                )
            del self.buffer[: payload_offset + length]
            frames.append((opcode, payload))
        return frames


def send_frame(connection: socket.socket, opcode: int, payload: bytes) -> None:
    mask = os.urandom(4)
    length = len(payload)
    header = bytearray([0x80 | opcode])
    if length < 126:
        header.append(0x80 | length)
    elif length < 65_536:
        header.append(0x80 | 126)
        header.extend(struct.pack("!H", length))
    else:
        header.append(0x80 | 127)
        header.extend(struct.pack("!Q", length))
    header.extend(mask)
    masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    connection.sendall(bytes(header) + masked)


def send_json(connection: socket.socket, frame: dict) -> None:
    send_frame(connection, 0x1, json.dumps(frame).encode("utf-8"))


def close_code(payload: bytes) -> int:
    return struct.unpack("!H", payload[:2])[0] if len(payload) >= 2 else 1005


def now_ms() -> int:
    return int(time.time() * 1000)


def write(path: Path, value: dict) -> None:
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")
    temporary.replace(path)


def arguments() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument("--ip", required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--host", required=True)
    parser.add_argument("--version", type=int, required=True)
    parser.add_argument("--min-version", type=int, required=True)
    parser.add_argument("--bearer", default="")
    parser.add_argument("--cookie", default="")
    parser.add_argument("--writer-ms", type=int, default=200)
    parser.add_argument("--stop-file", type=Path, required=True)
    parser.add_argument("--json-out", type=Path, required=True)
    parser.add_argument("--ready-file", type=Path, default=None)
    parser.add_argument("--timeout", type=float, default=1800.0)
    parser.add_argument("--probe-versions", default="")
    return parser.parse_args()


def connect(args: argparse.Namespace) -> tuple[socket.socket, Framer]:
    connection = socket.create_connection((args.ip, args.port), timeout=5)
    key = base64.b64encode(os.urandom(16)).decode("ascii")
    headers = [
        "GET /api/socket HTTP/1.1",
        f"Host: {args.host}",
        "Upgrade: websocket",
        "Connection: Upgrade",
        f"Sec-WebSocket-Key: {key}",
        "Sec-WebSocket-Version: 13",
    ]
    if args.bearer:
        headers.append(f"Authorization: Bearer {args.bearer}")
    elif args.cookie:
        headers.append(f"Cookie: {args.cookie}")
    else:
        raise SystemExit("one of --bearer or --cookie is required")
    connection.sendall(("\r\n".join(headers) + "\r\n\r\n").encode("ascii"))
    response = bytearray()
    while b"\r\n\r\n" not in response:
        chunk = connection.recv(4096)
        if not chunk:
            raise ConnectionError("the Gateway closed the upgrade")
        response.extend(chunk)
        if len(response) > 16 * 1024:
            raise ConnectionError("the upgrade headers are too large")
    head, rest = bytes(response).split(b"\r\n\r\n", 1)
    if not head.startswith(b"HTTP/1.1 101"):
        raise ConnectionError(head.split(b"\r\n", 1)[0].decode("ascii", "replace"))
    framer = Framer(connection)
    framer.buffer.extend(rest)
    return connection, framer


def greet(
    args: argparse.Namespace,
    connection: socket.socket,
    framer: Framer,
    version: int,
) -> tuple[str, dict]:
    send_json(
        connection,
        {
            "type": "hello",
            "version": version,
            "capabilities": [],
            "release": "cluster-chaos",
        },
    )
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        for opcode, payload in framer.read(0.2):
            if opcode == 0x8:
                return ("closed", {"code": close_code(payload)})
            if opcode == 0x9:
                send_frame(connection, 0xA, payload)
            elif opcode == 0x1:
                frame = json.loads(payload)
                kind = frame.get("type")
                if kind in {"hello", "protocol_error", "error"}:
                    return (kind, frame)
    raise TimeoutError("the Space did not answer the hello frame")


def retry_delay(attempt: int) -> float:
    if attempt <= 0:
        return random.uniform(0.0, 0.5)
    return min(30.0, 2 ** (attempt - 1)) * random.uniform(0.5, 1.5)


def run_probes(args: argparse.Namespace) -> int:
    probes = []
    for text in args.probe_versions.split(","):
        if not text.strip():
            continue
        version = int(text)
        item: dict = {"version": version}
        connection = None
        try:
            connection, framer = connect(args)
            outcome, frame = greet(args, connection, framer, version)
            item["outcome"] = outcome
            if outcome == "hello":
                item["server_version"] = frame.get("version")
                item["release"] = frame.get("release")
            elif outcome == "protocol_error":
                item["code"] = frame.get("code")
                item["message"] = frame.get("message")
            else:
                item["frame"] = frame
        except (ConnectionError, OSError, TimeoutError, ValueError) as error:
            item["error"] = str(error)
        finally:
            if connection is not None:
                connection.close()
        probes.append(item)
    write(args.json_out, {"probes": probes})
    return 0


def main() -> int:
    args = arguments()
    if args.probe_versions:
        return run_probes(args)

    evidence: dict = {
        "started_at_ms": now_ms(),
        "version": args.version,
        "min_version": args.min_version,
        "host": args.host,
        "connections": 0,
        "reconnects": 0,
        "handovers": [],
        "unexpected_closes": [],
        "protocol_errors": [],
        "command_errors": [],
        "cursor_expired": 0,
        "duplicate_events": [],
        "writer": {
            "sent": 0,
            "resent": 0,
            "ids": [],
            "commands": {},
            "expired": [],
        },
        "completed": False,
    }
    deadline = time.monotonic() + args.timeout
    connection: socket.socket | None = None
    framer: Framer | None = None
    last_cursor: str | None = None
    seen_events: set[str] = set()
    pending: dict[str, dict] = {}
    pending_handover: dict | None = None
    writer_index = 0
    next_writer = time.monotonic()
    attempt = 0
    backoff = 0.0
    stop_seen: float | None = None
    stopped = False

    def advance_cursor(cursor: str | None) -> None:
        nonlocal last_cursor
        if cursor is None:
            return
        if last_cursor is None or int(cursor) > int(last_cursor):
            last_cursor = str(cursor)

    def record_event(event: dict | None) -> None:
        if not event:
            return
        seq = event.get("seq")
        if seq is None:
            return
        seq = str(seq)
        if seq in seen_events:
            evidence["duplicate_events"].append(seq)
            advance_cursor(seq)
            return
        seen_events.add(seq)
        advance_cursor(seq)
        command = event.get("command")
        if command:
            item = evidence["writer"]["commands"].setdefault(
                command, {"events": 0, "confirmed": 0, "errors": 0}
            )
            item["events"] += 1

    try:
        while time.monotonic() < deadline:
            if args.stop_file.exists():
                if stop_seen is None:
                    stop_seen = time.monotonic()
                if connection is None or not pending or time.monotonic() - stop_seen > 10:
                    stopped = True
                    break
            if connection is None:
                if stop_seen is not None:
                    break
                if backoff:
                    time.sleep(min(backoff, 1.0))
                try:
                    connection, framer = connect(args)
                    outcome, frame = greet(
                        args, connection, framer, args.version
                    )
                    if outcome != "hello":
                        if outcome == "closed" and frame.get("code") == 1012:
                            evidence["reconnects"] += 1
                            if pending_handover is None:
                                pending_handover = {
                                    "close_at_ms": now_ms(),
                                    "close_code": 1012,
                                    "last_cursor_at_close": last_cursor,
                                    "hello_at_ms": None,
                                    "resume_at_ms": None,
                                    "handover_ms": None,
                                    "extra_closes": [],
                                }
                            else:
                                pending_handover["extra_closes"].append(
                                    {
                                        "close_at_ms": now_ms(),
                                        "close_code": 1012,
                                        "last_cursor_at_close": last_cursor,
                                    }
                                )
                            attempt = 0
                            backoff = retry_delay(0)
                        elif outcome == "closed":
                            evidence["unexpected_closes"].append(
                                {
                                    "at_ms": now_ms(),
                                    "during": "hello",
                                    "code": frame.get("code"),
                                }
                            )
                            attempt += 1
                            backoff = retry_delay(attempt)
                        else:
                            evidence["protocol_errors"].append(
                                {"where": "hello", "outcome": outcome, "frame": frame}
                            )
                            attempt += 1
                            backoff = retry_delay(attempt)
                        connection.close()
                        connection = None
                        continue
                    evidence["connections"] += 1
                    if args.ready_file is not None:
                        args.ready_file.touch()
                    attempt = 0
                    backoff = 0.0
                    answered = frame.get("version")
                    if answered != args.version:
                        evidence["protocol_errors"].append(
                            {
                                "where": "hello-echo",
                                "expected": args.version,
                                "answered": answered,
                            }
                        )
                    if pending_handover is not None:
                        pending_handover["hello_at_ms"] = now_ms()
                    subscribe: dict = {
                        "type": "subscribe",
                        "id": str(uuid.uuid4()),
                        "limit": 100,
                    }
                    if last_cursor is None:
                        subscribe["tail"] = True
                    else:
                        subscribe["cursor"] = last_cursor
                    send_json(connection, subscribe)
                    for item in pending.values():
                        send_json(connection, item["frame"])
                        evidence["writer"]["resent"] += 1
                except (ConnectionError, OSError, TimeoutError, ValueError) as error:
                    if connection is not None:
                        connection.close()
                    connection = None
                    attempt += 1
                    backoff = retry_delay(attempt)
                    if pending_handover is not None:
                        pending_handover["retry_errors"] = (
                            pending_handover.get("retry_errors", 0) + 1
                        )
                    else:
                        evidence["unexpected_closes"].append(
                            {
                                "at_ms": now_ms(),
                                "during": "connect",
                                "error": str(error),
                            }
                        )
                    continue

            try:
                frames = framer.read(0.05)
            except (ConnectionError, OSError) as error:
                connection.close()
                connection = None
                attempt += 1
                backoff = retry_delay(attempt)
                evidence["unexpected_closes"].append(
                    {
                        "at_ms": now_ms(),
                        "during": "read",
                        "error": str(error),
                    }
                )
                continue

            reconnecting = False
            for opcode, payload in frames:
                if opcode == 0x8:
                    code = close_code(payload)
                    connection.close()
                    connection = None
                    if code == 1012:
                        evidence["reconnects"] += 1
                        if pending_handover is None:
                            pending_handover = {
                                "close_at_ms": now_ms(),
                                "close_code": code,
                                "last_cursor_at_close": last_cursor,
                                "hello_at_ms": None,
                                "resume_at_ms": None,
                                "handover_ms": None,
                                "extra_closes": [],
                            }
                        else:
                            # A second 1012 before the first cursor resume is
                            # one outage: keep the first close instant so the
                            # measured handover covers the whole interval.
                            pending_handover["extra_closes"].append(
                                {
                                    "close_at_ms": now_ms(),
                                    "close_code": code,
                                    "last_cursor_at_close": last_cursor,
                                }
                            )
                        attempt = 0
                        backoff = retry_delay(0)
                    else:
                        evidence["unexpected_closes"].append(
                            {
                                "at_ms": now_ms(),
                                "during": "close",
                                "code": code,
                            }
                        )
                        attempt += 1
                        backoff = retry_delay(attempt)
                    reconnecting = True
                    break
                if opcode == 0x9:
                    send_frame(connection, 0xA, payload)
                    continue
                if opcode != 0x1:
                    continue
                frame = json.loads(payload)
                kind = frame.get("type")
                if kind == "hello":
                    if frame.get("version") != args.version:
                        evidence["protocol_errors"].append(
                            {
                                "where": "hello-echo",
                                "expected": args.version,
                                "answered": frame.get("version"),
                            }
                        )
                elif kind == "snapshot":
                    for event in frame.get("events") or []:
                        record_event(event)
                    cursor = frame.get("cursor")
                    advance_cursor(cursor)
                    if pending_handover is not None and (
                        pending_handover.get("resume_at_ms") is None
                    ):
                        pending_handover["resume_at_ms"] = now_ms()
                        pending_handover["resume_cursor"] = cursor
                        pending_handover["handover_ms"] = (
                            pending_handover["resume_at_ms"]
                            - pending_handover["close_at_ms"]
                        )
                        before = pending_handover.get("last_cursor_at_close")
                        if (
                            before is not None
                            and cursor is not None
                            and int(cursor) < int(before)
                        ):
                            evidence["protocol_errors"].append(
                                {
                                    "where": "resume",
                                    "last_cursor": before,
                                    "resume_cursor": cursor,
                                }
                            )
                        evidence["handovers"].append(pending_handover)
                        pending_handover = None
                elif kind == "event":
                    record_event(frame.get("event"))
                elif kind == "heartbeat":
                    advance_cursor(frame.get("cursor"))
                elif kind == "committed":
                    item = pending.get(frame.get("id"))
                    if item is not None:
                        item["committed"] = frame.get("seq")
                elif kind == "confirmed":
                    command_id = frame.get("id")
                    pending.pop(command_id, None)
                    if command_id is not None:
                        item = evidence["writer"]["commands"].setdefault(
                            command_id,
                            {"events": 0, "confirmed": 0, "errors": 0},
                        )
                        item["confirmed"] += 1
                elif kind == "error":
                    command_id = frame.get("id")
                    item = evidence["writer"]["commands"].setdefault(
                        command_id,
                        {"events": 0, "confirmed": 0, "errors": 0},
                    )
                    item["errors"] += 1
                    evidence["command_errors"].append(
                        {
                            "id": command_id,
                            "code": frame.get("code"),
                            "message": frame.get("message"),
                        }
                    )
                elif kind == "protocol_error":
                    if frame.get("code") == "cursor_expired":
                        evidence["cursor_expired"] += 1
                    evidence["protocol_errors"].append({"frame": frame})
            if reconnecting:
                continue

            now = time.monotonic()
            if stop_seen is None and now >= next_writer:
                mode = "steer" if writer_index % 2 == 0 else "queue"
                writer_index += 1
                command_id = str(uuid.uuid4())
                frame = {
                    "type": "command",
                    "id": command_id,
                    "command": {
                        "name": "preference_set",
                        "args": {"in_flight_mode": mode},
                    },
                }
                try:
                    send_json(connection, frame)
                except OSError as error:
                    evidence["unexpected_closes"].append(
                        {"at_ms": now_ms(), "during": "write", "error": str(error)}
                    )
                    connection.close()
                    connection = None
                    attempt += 1
                    backoff = retry_delay(attempt)
                    continue
                pending[command_id] = {
                    "frame": frame,
                    "deadline": now + 30.0,
                    "committed": None,
                }
                evidence["writer"]["sent"] += 1
                evidence["writer"]["ids"].append(command_id)
                evidence["writer"]["commands"].setdefault(
                    command_id, {"events": 0, "confirmed": 0, "errors": 0}
                )
                next_writer = now + args.writer_ms / 1000.0
            for command_id, item in list(pending.items()):
                if time.monotonic() > item["deadline"]:
                    evidence["writer"]["expired"].append(command_id)
                    pending.pop(command_id)
        evidence["completed"] = True
        evidence["stop_reason"] = "stop-file" if stopped else "deadline"
    except Exception as error:  # noqa: BLE001 - evidence must survive any fault
        evidence["error"] = f"{type(error).__name__}: {error}"
    finally:
        if connection is not None:
            try:
                connection.close()
            except OSError:
                pass
        if pending_handover is not None:
            evidence.setdefault("unfinished_handovers", []).append(pending_handover)
        write(args.json_out, evidence)
    return 0 if evidence.get("completed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
PY

  cat > "$run_tmp/http_sampler.py" <<'PY'
#!/usr/bin/env python3
"""Send continuous Control Plane, shell/static, and upload traffic."""

from __future__ import annotations

import argparse
import http.client
import json
import random
import re
import time
from pathlib import Path


def arguments() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument("--ip", required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--root-host", required=True)
    parser.add_argument("--space-host", required=True)
    parser.add_argument("--cookie", default="")
    parser.add_argument("--bearer", default="")
    parser.add_argument("--chat", required=True)
    parser.add_argument("--interval-ms", type=int, default=200)
    parser.add_argument("--stop-file", type=Path, required=True)
    parser.add_argument("--json-out", type=Path, required=True)
    parser.add_argument("--ready-file", type=Path, default=None)
    parser.add_argument("--timeout", type=float, default=1800.0)
    return parser.parse_args()


def write(path: Path, value: dict) -> None:
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")
    temporary.replace(path)


def call(
    args: argparse.Namespace,
    method: str,
    path: str,
    host: str,
    headers: dict[str, str],
    body: bytes | None = None,
) -> tuple[int, list[int], int, bytes, str | None]:
    raw: list[int] = []
    retries = 0
    for attempt in range(3):
        connection = None
        try:
            connection = http.client.HTTPConnection(args.ip, args.port, timeout=5)
            request_headers = {"Host": host, "Connection": "close", **headers}
            connection.request(method, path, body=body, headers=request_headers)
            response = connection.getresponse()
            data = response.read()
            raw.append(response.status)
            if response.status in {421, 502, 503} and attempt < 2:
                retries += 1
                time.sleep(0.2 + random.random() * 0.3)
                continue
            return response.status, raw, retries, data, None
        except (OSError, http.client.HTTPException) as error:
            raw.append(0)
            if attempt < 2:
                retries += 1
                time.sleep(0.2 + random.random() * 0.3)
                continue
            return 0, raw, retries, b"", str(error)
        finally:
            if connection is not None:
                connection.close()
    return 0, raw, retries, b"", "the request was never attempted"


def main() -> int:
    args = arguments()
    evidence: dict = {
        "started_at_ms": int(time.time() * 1000),
        "total": 0,
        "visible_errors": [],
        "raw_421": 0,
        "raw_5xx": 0,
        "retried": 0,
        "by_kind": {},
        "static": {"supported": False, "asset": None, "skipped": True},
        "completed": False,
    }
    root_headers = {"Cookie": args.cookie} if args.cookie else {}
    space_headers: dict[str, str] = {}
    if args.bearer:
        space_headers["Authorization"] = f"Bearer {args.bearer}"
    elif args.cookie:
        space_headers["Cookie"] = args.cookie
    origin = f"https://{args.space_host}"
    upload_headers = {
        **space_headers,
        "Origin": origin,
        "Referer": origin + "/",
        "Content-Type": "text/plain",
    }
    deadline = time.monotonic() + args.timeout
    upload_index = 0

    # Discover one real static asset when the image carries the browser client.
    code, raw, retries, body, error = call(
        args, "GET", "/api/shell", args.space_host, space_headers
    )
    evidence["raw_421"] += raw.count(421)
    evidence["raw_5xx"] += sum(1 for item in raw if 500 <= item <= 599)
    evidence["retried"] += retries
    static_assets = re.findall(r'(?:src|href)="([^"]+)"', body.decode("utf-8", "replace"))
    asset = next(
        (item for item in static_assets if item.startswith("/assets/")),
        None,
    )
    if code == 200:
        evidence["static"] = {
            "supported": True,
            "asset": asset or "/api/shell",
            "skipped": False,
        }
    else:
        evidence["static"]["detail"] = f"HTTP {code}: {error or 'no asset named'}"
    if error is not None or code not in {200, 404}:
        evidence["visible_errors"].append(
            {"kind": "shell", "code": code, "error": error}
        )
    if args.ready_file is not None:
        args.ready_file.touch()

    kinds = ["control", "session", "static", "upload"]
    cursor = 0
    next_request = time.monotonic()
    try:
        while time.monotonic() < deadline and not args.stop_file.exists():
            now = time.monotonic()
            if now < next_request:
                time.sleep(min(0.05, next_request - now))
                continue
            next_request = now + args.interval_ms / 1000.0
            kind = kinds[cursor % len(kinds)]
            cursor += 1
            if kind == "static" and not evidence["static"]["supported"]:
                continue
            headers = dict(space_headers)
            if kind == "control":
                status, raw, retries, body, error = call(
                    args, "GET", "/api/host/config", args.root_host, root_headers
                )
            elif kind == "session":
                status, raw, retries, body, error = call(
                    args, "GET", "/api/me", args.space_host, headers
                )
            elif kind == "static":
                status, raw, retries, body, error = call(
                    args, "GET", evidence["static"]["asset"], args.space_host, headers
                )
            else:
                upload_index += 1
                name = f"chaos-{upload_index}-{time.time_ns()}.txt"
                payload = f"seamless release upload {upload_index}\n".encode()
                status, raw, retries, body, error = call(
                    args,
                    "POST",
                    f"/api/chats/{args.chat}/files?name={name}&media_type=text/plain",
                    args.space_host,
                    upload_headers,
                    payload,
                )
            evidence["total"] += 1
            entry = evidence["by_kind"].setdefault(
                kind, {"samples": 0, "codes": {}, "retried": 0}
            )
            entry["samples"] += 1
            entry["retried"] += retries
            evidence["retried"] += retries
            evidence["raw_421"] += raw.count(421)
            evidence["raw_5xx"] += sum(1 for item in raw if 500 <= item <= 599)
            for item in raw:
                entry["codes"][str(item)] = entry["codes"].get(str(item), 0) + 1
            if status != 200:
                evidence["visible_errors"].append(
                    {"kind": kind, "code": status, "raw": raw, "error": error}
                )
        evidence["completed"] = True
    except Exception as error:  # noqa: BLE001 - evidence must survive any fault
        evidence["error"] = f"{type(error).__name__}: {error}"
    finally:
        write(args.json_out, evidence)
    return 0 if evidence.get("completed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
PY

  cat > "$run_tmp/model.py" <<'PY'
#!/usr/bin/env python3
"""A deterministic OpenAI-compatible Model for the seamless-release exercise.

`CHAOS_SLOW_MS: <n>` delays the first reply, when the request carries no tool
result, so a Run is in flight during a rollout. `CHAOS_SHELL: <command>` becomes
the shell Action; the Action's result becomes the final reply, so one Run
exercises a Model call, a Hosted Computer Action, and the Bot CLI callback the
Action makes.
"""

from __future__ import annotations

import json
import os
import re
import hashlib
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "chaos-model"
PORT = int(os.environ.get("PORT", "8080"))
REQUESTS: list[dict] = []
REQUESTS_LOCK = threading.Lock()


def marker_of(text: str) -> str:
    if "CHAOS_ACTIONS:" in text:
        return "unattended"
    if "CHAOS_EDGE:" in text:
        return "edge"
    if "CHAOS_SLOW_MS:" in text:
        return "foreground"
    return "other"


def record_request(raw: bytes, text: str, tool_count: int, kind: str) -> dict:
    entry = {
        "fingerprint": hashlib.sha256(raw).hexdigest(),
        "marker": marker_of(text),
        "tool_messages": tool_count,
        "kind": kind,
        "received_at_ms": int(time.time() * 1000),
        "answered_at_ms": None,
        "error": None,
    }
    with REQUESTS_LOCK:
        REQUESTS.append(entry)
    return entry


def mark_answered(entry: dict) -> None:
    with REQUESTS_LOCK:
        entry["answered_at_ms"] = int(time.time() * 1000)


def mark_failed(entry: dict, error: BaseException) -> None:
    with REQUESTS_LOCK:
        entry["error"] = f"{type(error).__name__}: {error}"


def text_of(content: object) -> str:
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return "\n".join(
            part.get("text", "")
            for part in content
            if isinstance(part, dict) and isinstance(part.get("text"), str)
        )
    return ""


def user_text(messages: list[dict]) -> str:
    for message in reversed(messages):
        if isinstance(message, dict) and message.get("role") == "user":
            return text_of(message.get("content"))
    return ""


def tool_text(messages: list[dict]) -> str | None:
    for message in reversed(messages):
        if isinstance(message, dict) and message.get("role") == "tool":
            return text_of(message.get("content"))
    return None


def shell_command(text: str) -> str:
    match = re.search(r"CHAOS_SHELL:\s*([\s\S]*)", text)
    return match.group(1).strip() if match else "echo chaos-default-ok"


def second_command(text: str) -> str:
    match = re.search(r"CHAOS_SHELL2:\s*([\s\S]*)", text)
    return (
        match.group(1).strip()
        if match
        else "echo chaos-second-action-ok"
    )


def action_count(text: str) -> int:
    match = re.search(r"CHAOS_ACTIONS:\s*(\d+)", text)
    return int(match.group(1)) if match else 1


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args: object) -> None:
        return

    def send_json(self, code: int, payload: dict) -> None:
        body = json.dumps(payload).encode("utf-8")
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        if self.path == "/v1/models":
            self.send_json(
                200,
                {
                    "object": "list",
                    "data": [
                        {
                            "id": MODEL,
                            "object": "model",
                            "created": 0,
                            "owned_by": "neha-chaos",
                        }
                    ],
                },
            )
        elif self.path == "/healthz":
            self.send_json(200, {"status": "ok"})
        elif self.path == "/requests":
            with REQUESTS_LOCK:
                snapshot = [dict(item) for item in REQUESTS]
            self.send_json(200, {"requests": snapshot})
        else:
            self.send_json(404, {"error": {"message": "not found"}})

    def do_POST(self) -> None:
        if self.path != "/v1/chat/completions":
            self.send_json(404, {"error": {"message": "not found"}})
            return
        length = int(self.headers.get("content-length", "0"))
        raw = self.rfile.read(length)
        try:
            payload = json.loads(raw)
        except json.JSONDecodeError:
            self.send_json(400, {"error": {"message": "invalid JSON"}})
            return
        messages = payload.get("messages") or []
        text = user_text(messages)
        tool_messages = [
            message
            for message in messages
            if isinstance(message, dict) and message.get("role") == "tool"
        ]
        want_actions = action_count(text)
        result = tool_text(messages) if len(tool_messages) >= want_actions else None
        entry = record_request(
            raw,
            text,
            len(tool_messages),
            "final" if result is not None else "tool_call",
        )
        slow = re.search(r"CHAOS_SLOW_MS:\s*(\d+)", text)
        if slow and not tool_messages:
            time.sleep(min(int(slow.group(1)), 120_000) / 1000.0)
        base = {
            "id": f"chatcmpl-{uuid.uuid4()}",
            "object": "chat.completion.chunk",
            "created": 0,
            "model": MODEL,
        }
        usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        if result is not None:
            chunks = [
                {
                    **base,
                    "choices": [
                        {
                            "index": 0,
                            "delta": {"role": "assistant", "content": result},
                            "finish_reason": None,
                        }
                    ],
                },
                {
                    **base,
                    "choices": [
                        {"index": 0, "delta": {}, "finish_reason": "stop"}
                    ],
                    "usage": usage,
                },
            ]
        else:
            command = (
                shell_command(text)
                if not tool_messages
                else second_command(text)
            )
            chunks = [
                {
                    **base,
                    "choices": [
                        {
                            "index": 0,
                            "delta": {
                                "role": "assistant",
                                "tool_calls": [
                                    {
                                        "index": 0,
                                        "id": f"call-{uuid.uuid4()}",
                                        "type": "function",
                                        "function": {
                                            "name": "shell",
                                            "arguments": json.dumps(
                                                {"command": command}
                                            ),
                                        },
                                    }
                                ],
                            },
                            "finish_reason": None,
                        }
                    ],
                },
                {
                    **base,
                    "choices": [
                        {
                            "index": 0,
                            "delta": {},
                            "finish_reason": "tool_calls",
                        }
                    ],
                    "usage": usage,
                },
            ]
        body = "".join(
            f"data: {json.dumps(chunk)}\n\n" for chunk in chunks
        ) + "data: [DONE]\n\n"
        encoded = body.encode("utf-8")
        try:
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.send_header("cache-control", "no-cache")
            self.send_header("content-length", str(len(encoded)))
            self.end_headers()
            self.wfile.write(encoded)
            mark_answered(entry)
        except Exception as error:  # noqa: BLE001 - record the failed answer
            mark_failed(entry, error)
            raise


if __name__ == "__main__":
    server = ThreadingHTTPServer(("0.0.0.0", PORT), Handler)
    server.serve_forever()
PY

  cat > "$run_tmp/lease_watch.py" <<'PY'
#!/usr/bin/env python3
"""Measure release -> claim -> Run progress for the client-free drain gate.

The release clock starts when the old Owner releases the lease and
`space_leases.owner_pod_id` becomes NULL. The claim and the Run's first progress
event are measured from that instant, so a long NULL window cannot be hidden by
waiting for the new Owner first.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import time
from pathlib import Path


def arguments() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument("--docker", required=True)
    parser.add_argument("--pg", required=True)
    parser.add_argument("--space-id", required=True)
    parser.add_argument("--old-owner", required=True)
    parser.add_argument("--runs", required=True)
    parser.add_argument("--json-out", type=Path, required=True)
    parser.add_argument("--stop-file", type=Path, required=True)
    parser.add_argument("--ready-file", type=Path, default=None)
    parser.add_argument("--timeout", type=float, default=600.0)
    return parser.parse_args()


def now_ms() -> int:
    return int(time.time() * 1000)


def write(path: Path, value: dict) -> None:
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")
    temporary.replace(path)


def main() -> int:
    args = arguments()
    runs = [item for item in args.runs.split(",") if item]
    evidence: dict = {
        "old_owner": args.old_owner,
        "null_seen": False,
        "released_at_ms": None,
        "claimed_at_ms": None,
        "claim_ms": None,
        "new_owner": None,
        "runs": {
            run: {
                "status_at_release": None,
                "seq_at_release": None,
                "advanced_at_ms": None,
                "resume_ms": None,
                "completed_before_release": False,
            }
            for run in runs
        },
        "completed": False,
    }
    run_ids = ",".join("'" + run + "'" for run in runs)
    statement = (
        "SELECT 'owner|' || COALESCE(owner_pod_id::text, '') "
        "FROM space_leases WHERE space_id = '" + args.space_id + "' "
        "UNION ALL "
        "SELECT 'run|' || run_id || '|' || status || '|' || seq "
        "FROM runs WHERE run_id IN (" + run_ids + ")"
    )

    def sql(query: str) -> str:
        return subprocess.check_output(
            [
                args.docker,
                "exec",
                args.pg,
                "psql",
                "-U",
                "postgres",
                "-d",
                "postgres",
                "-Atc",
                query,
            ],
            stderr=subprocess.DEVNULL,
            text=True,
        ).strip()

    def sample() -> tuple[str | None, dict[str, tuple[str, str]]]:
        owner: str | None = None
        rows: dict[str, tuple[str, str]] = {}
        for line in sql(statement).splitlines():
            if line.startswith("owner|"):
                owner = line[len("owner|") :]
            elif line.startswith("run|"):
                parts = line.split("|")
                if len(parts) == 4:
                    rows[parts[1]] = (parts[2], parts[3])
        return owner, rows

    def take_baseline(rows: dict[str, tuple[str, str]]) -> None:
        for run in runs:
            row = rows.get(run)
            if row is None:
                continue
            item = evidence["runs"][run]
            item["status_at_release"] = row[0]
            item["seq_at_release"] = row[1]
            if row[0] in {"succeeded", "failed", "cancelled"}:
                item["completed_before_release"] = True

    def mark_advance(rows: dict[str, tuple[str, str]]) -> None:
        for run in runs:
            item = evidence["runs"][run]
            if item["advanced_at_ms"] is not None:
                continue
            if item["completed_before_release"]:
                item["advanced_at_ms"] = evidence["released_at_ms"]
                item["resume_ms"] = 0
                continue
            row = rows.get(run)
            if row is None:
                continue
            status, seq = row
            if (
                item["seq_at_release"] is not None
                and int(seq) > int(item["seq_at_release"])
            ):
                item["advanced_at_ms"] = now_ms()
                item["resume_ms"] = (
                    item["advanced_at_ms"] - evidence["released_at_ms"]
                )
                item["status_at_advance"] = status

    deadline = time.monotonic() + args.timeout
    previous: dict[str, tuple[str, str]] = {}
    previous_sample_at: int | None = None
    released = False
    ready = False
    skip_advance = False

    def next_sample() -> tuple[str | None, dict[str, tuple[str, str]]]:
        while time.monotonic() < deadline:
            try:
                return sample()
            except (OSError, subprocess.SubprocessError):
                time.sleep(0.05)
        raise TimeoutError("the lease sampler did not answer")

    while time.monotonic() < deadline:
        owner, rows = next_sample()
        sample_at = now_ms()
        if not ready:
            ready = True
            if args.ready_file is not None:
                args.ready_file.touch()
        if not released:
            if owner == "":
                released = True
                evidence["null_seen"] = True
                # The release happened after the last sample that still saw the
                # old owner; start the clock there so a missed sample cannot
                # shorten the measured outage.
                evidence["released_at_ms"] = previous_sample_at or sample_at
                evidence["released_observed_at_ms"] = sample_at
                # The Run's state at the release sample includes the old
                # owner's final writes; new progress must exceed it.
                take_baseline(rows)
            elif owner and owner != args.old_owner:
                # The NULL window fell between samples. Bound the release at
                # the last old-owner observation and use the claim sample as
                # the Run baseline, so the old owner's final event cannot be
                # mistaken for new progress.
                released = True
                evidence["null_seen"] = False
                evidence["released_at_ms"] = previous_sample_at or sample_at
                evidence["released_observed_at_ms"] = sample_at
                evidence["claimed_at_ms"] = sample_at
                evidence["claim_ms"] = sample_at - evidence["released_at_ms"]
                evidence["new_owner"] = owner
                take_baseline(rows)
                skip_advance = True
            else:
                previous = dict(rows)
                previous_sample_at = sample_at
                if args.stop_file.exists():
                    break
                time.sleep(0.05)
                continue
        if evidence["claimed_at_ms"] is None and owner and owner != args.old_owner:
            evidence["claimed_at_ms"] = sample_at
            evidence["claim_ms"] = sample_at - evidence["released_at_ms"]
            evidence["new_owner"] = owner
        if not skip_advance:
            mark_advance(rows)
        skip_advance = False
        if all(
            evidence["runs"][run]["advanced_at_ms"] is not None for run in runs
        ):
            break
        if args.stop_file.exists():
            break
        time.sleep(0.05)
    if evidence["released_at_ms"] is None:
        evidence["error"] = "the Space lease was not released"
        write(args.json_out, evidence)
        return 1
    if evidence["claimed_at_ms"] is not None:
        evidence["claim_ms"] = (
            evidence["claimed_at_ms"] - evidence["released_at_ms"]
        )
    for run in runs:
        item = evidence["runs"][run]
        if item["completed_before_release"] and item["advanced_at_ms"] is None:
            item["advanced_at_ms"] = evidence["released_at_ms"]
            item["resume_ms"] = 0
    evidence["completed"] = True
    write(args.json_out, evidence)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
PY
}

render_manifests() {
  local space_tag=$1
  local worker_tag=$2
  local out=$3
  local pg_ip=$4
  local s3_ip=$5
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
    "$run_tmp/$out.yaml" "$run_tmp/$out-space.yaml" "$run_tmp/$out-edge.yaml" \
    "$run_tmp/jobs" "$pg_ip" "$s3_ip" "$space_tag" "$worker_tag" \
    "$supervisor_image" "$run_id" "$public_port" "$chaos_domain" "$single_space" <<'PY'
from pathlib import Path
import sys
import yaml

(
    source,
    namespaces_path,
    resources_path,
    space_path,
    edge_path,
    jobs_dir,
    pg_ip,
    s3_ip,
    space_image,
    worker_image,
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
def set_env(container: dict, name: str, value: str) -> None:
    entries = container.setdefault("env", [])
    for entry in entries:
        if entry["name"] == name:
            entry.pop("valueFrom", None)
            entry["value"] = value
            return
    entries.append({"name": name, "value": value})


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
        if name in {"allow-cluster-object-store", "allow-cluster-transfer-object-store"}:
            document["spec"]["egress"][0]["to"][0]["ipBlock"]["cidr"] = f"{s3_ip}/32"
            document["spec"]["egress"][0]["ports"][0]["port"] = 8333
    if kind in {"Deployment", "Job"}:
        if kind == "Deployment" and metadata.get("name") == "neha-supervisor":
            # The disposable harness and Model live on the control plane; keep
            # both Supervisor replicas (Leader and Standby) there too, so
            # draining a Worker node exercises the Space handover without taking
            # the Supervisor with it.
            pod_spec = document["spec"]["template"]["spec"]
            pod_spec["nodeSelector"] = {
                "node-role.kubernetes.io/control-plane": ""
            }
            pod_spec["tolerations"] = [
                {
                    "key": "node-role.kubernetes.io/control-plane",
                    "operator": "Exists",
                    "effect": "NoSchedule",
                }
            ]
        for container in document["spec"]["template"]["spec"]["containers"]:
            if "neha-space" in str(container.get("image", "")):
                container["image"] = space_image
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
                elif entry["name"] in {"NEHA_WORKER_IMAGE", "NEHA_CLEANUP_IMAGE"}:
                    entry["value"] = worker_image
                elif entry["name"] == "NEHA_WORKER_STORAGE_CLASS":
                    entry["value"] = "standard"
                elif entry["name"] == "NEHA_WORKER_RUNTIME_CLASS":
                    entry["value"] = ""
                elif entry["name"] in {
                    "NEHA_WORKER_IDLE_SECONDS",
                    "NEHA_WORKER_WATCHER_IDLE_SECONDS",
                }:
                    entry["value"] = "3600"
            for probe_name in ("startupProbe", "readinessProbe", "livenessProbe"):
                probe = container.get(probe_name, {}).get("httpGet", {})
                for header in probe.get("httpHeaders", []):
                    if header.get("name") == "Host":
                        header["value"] = root_authority
        if kind == "Deployment" and metadata.get("name") == "neha-host":
            # The exercise creates a second, client-free Space for the
            # unattended Run; the default per-Account quota of one Space would
            # refuse it.
            set_env(
                document["spec"]["template"]["spec"]["containers"][0],
                "NEHA_DEFAULT_SPACE_QUOTA",
                "5",
            )
        if kind == "Deployment" and metadata.get("name") == "neha-space":
            # The in-cluster chaos Model Service uses a private ClusterIP.
            set_env(
                document["spec"]["template"]["spec"]["containers"][0],
                "NEHA_ALLOW_PRIVATE_ENDPOINTS",
                "1",
            )
    if kind == "Job":
        (jobs_dir / f"{metadata['name']}.yaml").write_text(yaml.safe_dump(document, sort_keys=False))
    else:
        resources.append(document)
Path(namespaces_path).write_text(yaml.safe_dump_all(namespaces, sort_keys=False))
Path(resources_path).write_text(yaml.safe_dump_all(resources, sort_keys=False))
space = [
    document
    for document in resources
    if document.get("kind") == "Deployment"
    and document["metadata"]["name"] == "neha-space"
]
edge = [
    document
    for document in resources
    if document.get("kind") == "Deployment"
    and document["metadata"]["name"]
    in {"neha-gateway", "neha-host", "neha-supervisor"}
]
assert len(space) == 1 and len(edge) == 3
Path(space_path).write_text(yaml.safe_dump_all(space, sort_keys=False))
Path(edge_path).write_text(yaml.safe_dump_all(edge, sort_keys=False))
PY
}

validate_chaos_manifests() {
  local resources=$1
  local expected_space=$2
  local expected_worker=$3
  python3 - "$resources" "$run_tmp/jobs" "$single_space" \
    "$chaos_domain" "$root_authority" "$root_origin" \
    "$expected_space" "$expected_worker" "$supervisor_image" <<'PY'
from pathlib import Path
import sys
import yaml

(
    resources_path,
    jobs_dir,
    single_space,
    domain,
    authority,
    origin,
    expected_space,
    expected_worker,
    expected_supervisor,
) = sys.argv[1:]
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
for name in ("neha-gateway", "neha-host", "neha-space"):
    deployment = deployments[name]
    assert deployment["spec"]["strategy"]["rollingUpdate"] == {
        "maxSurge": "100%",
        "maxUnavailable": 0,
    }, name
    container = deployment["spec"]["template"]["spec"]["containers"][0]
    assert container["image"] == expected_space, (name, container["image"])
    assert container["readinessProbe"]["periodSeconds"] == 2, name
    assert container["readinessProbe"]["failureThreshold"] == 1, name
    assert container["lifecycle"]["preStop"]["exec"]["command"] == [
        "/bin/sleep",
        "5",
    ], name
space = deployments["neha-space"]["spec"]["template"]["spec"]
assert space["terminationGracePeriodSeconds"] == 150
supervisor_deployment = deployments["neha-supervisor"]
assert supervisor_deployment["spec"]["replicas"] == 2
assert supervisor_deployment["spec"]["strategy"]["type"] == "RollingUpdate"
assert supervisor_deployment["spec"]["strategy"]["rollingUpdate"] == {
    "maxSurge": 1,
    "maxUnavailable": 0,
}
supervisor_pod = supervisor_deployment["spec"]["template"]["spec"]
assert supervisor_pod["terminationGracePeriodSeconds"] == 45
supervisor_container = supervisor_pod["containers"][0]
assert supervisor_container["readinessProbe"]["httpGet"]["path"] == "/readyz"
assert supervisor_container["readinessProbe"]["periodSeconds"] == 2
assert supervisor_container["readinessProbe"]["failureThreshold"] == 1
assert supervisor_container["lifecycle"]["preStop"]["exec"]["command"] == [
    "/bin/sleep",
    "5",
]
supervisor = deployments["neha-supervisor"]["spec"]["template"]["spec"]["containers"][0]
supervisor_env = {entry["name"]: entry.get("value", "") for entry in supervisor["env"]}
assert supervisor["image"] == expected_supervisor
assert supervisor_env["NEHA_POD_ADDR"] == "$(POD_IP):8787"
assert supervisor_env["NEHA_SUPERVISOR_LEADER_ELECTION"] == "true"
assert supervisor_env["NEHA_WORKER_IMAGE"] == expected_worker
assert supervisor_env["NEHA_CLEANUP_IMAGE"] == expected_worker
assert supervisor_env["NEHA_WORKER_STORAGE_CLASS"] == "standard"
assert supervisor_env["NEHA_WORKER_RUNTIME_CLASS"] == ""
leases = [document for document in documents if document.get("kind") == "Lease"]
assert len(leases) == 1, leases
assert leases[0]["metadata"]["name"] == "neha-supervisor-leader"
assert leases[0]["metadata"]["namespace"] == "neha-system"
assert leases[0]["spec"]["leaseDurationSeconds"] == 15
leader_role = next(
    document
    for document in documents
    if document.get("kind") == "Role"
    and document["metadata"]["name"] == "neha-supervisor-leader"
    and document["metadata"]["namespace"] == "neha-system"
)
assert leader_role["rules"] == [
    {
        "apiGroups": ["coordination.k8s.io"],
        "resources": ["leases"],
        "resourceNames": ["neha-supervisor-leader"],
        "verbs": ["get", "update", "patch"],
    }
]
assert any(
    document.get("kind") == "PodDisruptionBudget"
    and document["metadata"]["name"] == "neha-supervisor"
    and document["spec"]["minAvailable"] == 1
    for document in documents
), "the chaos Cluster render must include the Supervisor PDB"
space_env = {
    entry["name"]: entry.get("value", "")
    for entry in deployments["neha-space"]["spec"]["template"]["spec"]["containers"][0]["env"]
}
assert space_env["NEHA_WORKER_IMAGE"] == expected_worker
assert space_env["NEHA_ALLOW_PRIVATE_ENDPOINTS"] == "1"
assert space_env["NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS"] == "0"
assert space_env["NEHA_COMPUTE_POOL"] == "default"
assert space_env["NEHA_COMPUTE_POOLS"] == "default"
gateway_env = {
    entry["name"]: entry.get("value", "")
    for entry in deployments["neha-gateway"]["spec"]["template"]["spec"]["containers"][0]["env"]
}
assert gateway_env["NEHA_LOCAL_COMPUTE_POOLS"] == "default"
assert gateway_env["NEHA_COMPUTE_POOL_GATEWAYS"] == ""
assert gateway_env["NEHA_GATEWAY_POOL_ONLY"] == "0"
system_store = next(
    document
    for document in documents
    if document.get("kind") == "NetworkPolicy"
    and document["metadata"]["name"] == "allow-cluster-object-store"
)
transfer_store = next(
    document
    for document in documents
    if document.get("kind") == "NetworkPolicy"
    and document["metadata"]["name"] == "allow-cluster-transfer-object-store"
)
assert transfer_store["metadata"]["namespace"] == "neha-workers"
assert transfer_store["spec"]["podSelector"]["matchLabels"] == {"neha.worker": "1"}
assert transfer_store["spec"]["podSelector"]["matchExpressions"] == [
    {"key": "neha.role", "operator": "In", "values": ["transfer"]}
]
assert (
    transfer_store["spec"]["egress"][0]["to"][0]["ipBlock"]["cidr"]
    == system_store["spec"]["egress"][0]["to"][0]["ipBlock"]["cidr"]
)
assert (
    transfer_store["spec"]["egress"][0]["ports"][0]["port"]
    == system_store["spec"]["egress"][0]["ports"][0]["port"]
)
allow_space = next(
    document
    for document in documents
    if document.get("kind") == "NetworkPolicy"
    and document["metadata"]["name"] == "allow-space"
    and document["metadata"]["namespace"] == "neha-workers"
)
assert allow_space["spec"]["podSelector"]["matchExpressions"] == [
    {"key": "neha.role", "operator": "NotIn", "values": ["transfer"]}
]
allow_workers = next(
    document
    for document in documents
    if document.get("kind") == "NetworkPolicy"
    and document["metadata"]["name"] == "allow-workers"
    and document["metadata"]["namespace"] == "neha-system"
)
assert allow_workers["spec"]["ingress"][0]["from"][0]["podSelector"][
    "matchExpressions"
] == [{"key": "neha.role", "operator": "NotIn", "values": ["transfer"]}]
host_env = {
    entry["name"]: entry.get("value", "")
    for entry in deployments["neha-host"]["spec"]["template"]["spec"]["containers"][0]["env"]
}
assert host_env["NEHA_DEFAULT_SPACE_QUOTA"] == "5"
assert host_env["NEHA_COMPUTE_POOL"] == "default"
assert host_env["NEHA_COMPUTE_POOLS"] == "default"
assert host_env["NEHA_LOCAL_COMPUTE_POOLS"] == "default"
for path in Path(jobs_dir).glob("*.yaml"):
    for document in yaml.safe_load_all(path.read_text()):
        if not document:
            continue
        container = document["spec"]["template"]["spec"]["containers"][0]
        assert container["image"] == expected_space, (document["metadata"]["name"], container["image"])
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
        assert container["args"] == ["--role", role]
        settings = {entry["name"]: entry.get("value", "") for entry in container["env"]}
        assert settings["NEHA_MULTI_SPACE"] == "0"
print(f"Chaos manifests valid: mode={single_space} domain={domain} origin={origin}")
PY
}

if [[ $dry_run == 1 ]]; then
  gateway_port=${NEHA_CHAOS_GATEWAY_PORT:-54321}
  root_authority="$chaos_domain:$public_port"
  root_origin="https://$root_authority"
  write_harness_scripts
  for script in ws_client.py http_sampler.py model.py lease_watch.py; do
    python3 -m py_compile "$run_tmp/$script"
  done
  render_manifests "$space_image" "$worker_image" release-1 192.0.2.20 192.0.2.21
  validate_chaos_manifests "$run_tmp/release-1.yaml" "$space_image" "$worker_image"
  render_manifests "$space_image_next" "$worker_image_next" release-2 192.0.2.20 192.0.2.21
  validate_chaos_manifests "$run_tmp/release-2.yaml" "$space_image_next" "$worker_image_next"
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
root_authority="$chaos_domain:$public_port"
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
  cargo build --locked -p neha-computer --bin neha-worker --features daemon
  cargo build --locked -p neha-supervisor-k8s
fi
binary="$repo/target/debug/neha"
worker_binary="$repo/target/debug/neha-worker"
supervisor_binary="$repo/target/debug/neha-supervisor-k8s"
[[ -x "$binary" && -x "$worker_binary" && -x "$supervisor_binary" ]]
mkdir -p "$run_tmp/image"
cp "$binary" "$run_tmp/image/neha"
cp "$worker_binary" "$run_tmp/image/neha-worker"
cp "$supervisor_binary" "$run_tmp/image/neha-supervisor-k8s"
# The continuous static-resource load needs the real browser client. Fail
# before the cluster work rather than reporting a skipped load as passed.
if [[ ! -f "$repo/ui/dist/index.html" ]]; then
  echo "ui/dist/index.html is required by the static-resource gate;" >&2
  echo "run 'pnpm --dir ui run build' before deploy/k8s/chaos.sh" >&2
  exit 1
fi
cp -R "$repo/ui/dist" "$run_tmp/image/ui"
ui_entrypoint='["neha", "serve", "--port", "7337", "--ui", "/app/ui"]'
{
  cat <<'DOCKERFILE'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates python3 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha
COPY neha /usr/local/bin/neha
COPY neha-worker /usr/local/bin/neha-worker
COPY ui /app/ui
DOCKERFILE
  cat <<DOCKERFILE
USER 10001:10001
ENV NEHA_HOME=/data HOME=/data/home NEHA_BIND=0.0.0.0
ENTRYPOINT $ui_entrypoint
DOCKERFILE
} > "$run_tmp/image/Dockerfile.space"
cat > "$run_tmp/image/Dockerfile.worker" <<'DOCKERFILE'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha
COPY neha-worker /usr/local/bin/neha-worker
RUN ln -s /usr/local/bin/neha-worker /usr/local/bin/neha
USER 10001:10001
WORKDIR /workspace
ENTRYPOINT ["neha-worker"]
DOCKERFILE
cat > "$run_tmp/image/Dockerfile.supervisor" <<'DOCKERFILE'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha
COPY neha-supervisor-k8s /usr/local/bin/neha-supervisor-k8s
USER 10001:10001
EXPOSE 8787
ENTRYPOINT ["neha-supervisor-k8s"]
DOCKERFILE
"$docker_bin" build -f "$run_tmp/image/Dockerfile.space" -t "$space_image" "$run_tmp/image" >/dev/null
"$docker_bin" tag "$space_image" "$space_image_next"
"$docker_bin" build -f "$run_tmp/image/Dockerfile.worker" -t "$worker_image" "$run_tmp/image" >/dev/null
"$docker_bin" tag "$worker_image" "$worker_image_next"
"$docker_bin" build -f "$run_tmp/image/Dockerfile.supervisor" -t "$supervisor_image" "$run_tmp/image" >/dev/null
"$docker_bin" save "$space_image" "$space_image_next" "$worker_image" "$worker_image_next" \
  "$supervisor_image" -o "$run_tmp/image.tar"
"$kind_bin" load image-archive --name "$cluster" "$run_tmp/image.tar"

render_manifests "$space_image" "$worker_image" release-1 "$pg_ip" "$s3_ip"
validate_chaos_manifests "$run_tmp/release-1.yaml" "$space_image" "$worker_image"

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
k apply -f "$run_tmp/release-1.yaml"
for deployment in neha-gateway neha-host neha-space neha-supervisor; do
  k -n neha-system rollout status "deployment/$deployment" --timeout="$rollout_timeout"
done
# Render the second release now: the expand Job already ran with the first
# image, and the contract Job below must run with the second.
render_manifests "$space_image_next" "$worker_image_next" release-2 "$pg_ip" "$s3_ip"
validate_chaos_manifests "$run_tmp/release-2.yaml" "$space_image_next" "$worker_image_next"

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

operator_token=$(k -n neha-system exec deployment/neha-host -- cat /data/host/operator-token)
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
space_address=home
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
  -H "Host: home.$chaos_domain:$public_port" \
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
# The unattended Run needs a Space with no browser subscription and no HTTP
# sampler: a client-free Space proves the wake/index fallback, not another
# client's reconnect.
curl -fsS --max-time 10 -X POST "http://127.0.0.1:$gateway_port/api/host/spaces" \
  -H "Host: $root_authority" -H "Origin: $root_origin" \
  -H "Cookie: $host_cookie" -H 'Content-Type: application/json' \
  --data '{"name":"Quiet","address":"quiet"}' -o "$run_tmp/quiet-space.json"
quiet_space_id=$(python3 - "$run_tmp/quiet-space.json" <<'PY'
import json
from pathlib import Path
import sys
print(json.loads(Path(sys.argv[1]).read_text())["space"]["id"])
PY
)
[[ -n "$quiet_space_id" ]]
curl -fsS --max-time 10 -X POST \
  "http://127.0.0.1:$gateway_port/api/host/spaces/$quiet_space_id/enter" \
  -H "Host: $root_authority" -H "Origin: $root_origin" \
  -H "Cookie: $host_cookie" -H 'Content-Type: application/json' \
  --data '{}' -o "$run_tmp/quiet-handoff.json"
quiet_handoff_path=$(python3 - "$run_tmp/quiet-handoff.json" <<'PY'
from urllib.parse import urlsplit
import json
from pathlib import Path
import sys
url = urlsplit(json.loads(Path(sys.argv[1]).read_text())["url"])
print(url.path + ("?" + url.query if url.query else ""))
PY
)
curl -sS --max-time 10 --resolve "quiet.$chaos_domain:$gateway_port:127.0.0.1" \
  -H "Host: quiet.$chaos_domain:$public_port" \
  -H "Referer: $root_origin/" \
  "http://quiet.$chaos_domain:$gateway_port$quiet_handoff_path" \
  -D "$run_tmp/quiet-handoff.headers" -o /dev/null
cp "$run_tmp/quiet-handoff.headers" "$evidence/quiet-handoff.headers"
quiet_token=$(python3 - "$run_tmp/quiet-handoff.headers" "$quiet_space_id" <<'PY'
from pathlib import Path
import sys
needle = f"neha_space_{sys.argv[2]}="
for line in Path(sys.argv[1]).read_text().splitlines():
    if line.lower().startswith("set-cookie:") and needle in line:
        print(line.split(":", 1)[1].strip().split(";", 1)[0].split("=", 1)[1])
        break
PY
)
[[ -n "$quiet_token" ]]
curl -fsS --max-time 10 --resolve "quiet.$chaos_domain:$gateway_port:127.0.0.1" \
  -H "Host: quiet.$chaos_domain:$public_port" \
  -H "Authorization: Bearer $quiet_token" \
  "http://quiet.$chaos_domain:$gateway_port/api/me" -o "$run_tmp/quiet-me.json"
echo "Quiet Space handed off: $quiet_space_id (no client)"

protocol_version=$(python3 - "$repo/crates/neha/src/surface.rs" <<'PY'
import re
from pathlib import Path
import sys
match = re.search(r"pub const PROTOCOL_VERSION: u16 = (\d+);", Path(sys.argv[1]).read_text())
assert match
print(match.group(1))
PY
)
min_protocol_version=$(python3 - "$repo/crates/neha/src/surface.rs" <<'PY'
import re
from pathlib import Path
import sys
match = re.search(r"pub const MIN_PROTOCOL_VERSION: u16 = (\d+);", Path(sys.argv[1]).read_text())
assert match
print(match.group(1))
PY
)
space_origin="home.$chaos_domain:$gateway_port"
space_auth_token=$token
space_auth=("--bearer" "$token")

k get pods -n neha-system -w -o custom-columns='NAME:.metadata.name,PHASE:.status.phase,NODE:.spec.nodeName' \
  | while IFS= read -r line; do printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$line"; done \
  > "$evidence/pods-watch.txt" &
watch_pid=$!

{
  git -C "$repo" rev-parse HEAD
  "$docker_bin" image inspect "$space_image" --format '{{.Id}}'
  "$docker_bin" image inspect "$space_image_next" --format '{{.Id}}'
  "$docker_bin" image inspect "$worker_image" --format '{{.Id}}'
  "$docker_bin" image inspect "$supervisor_image" --format '{{.Id}}'
  printf 'cluster=%s\nrun=%s\n' "$cluster" "$run_id"
} > "$evidence/metadata.txt"

# One release pair is built from this checkout; the two tags carry the same
# binary, so the upgrade and undo exercise the PR 2 plumbing rather than an
# N-1 binary. `just test-chaos` (eng/test-chaos.sh) remains the N-1 binary
# compatibility gate: a real pre-PR-2 binary has no 1012 drain, so an undo to
# it cannot meet the handover gate.

sql() {
  "$docker_bin" exec "$pg_name" psql -U postgres -d postgres -Atc "$1"
}

current_owner() {
  local space=${1:-$space_id}
  sql "SELECT COALESCE(owner_pod_id, '') FROM space_leases WHERE space_id = '$space'"
}

now_ms() {
  python3 -c 'import time; print(int(time.time() * 1000))'
}

cli() {
  k -n neha-system exec "$cli_pod" -- env \
    NEHA_CREDENTIAL=/cred/credential.json HOME=/tmp \
    NEHA_PROVIDER_KEY=chaos-key NEHA_LOG=error neha "$@"
}

cli_quiet() {
  k -n neha-system exec "$cli_pod" -- env \
    NEHA_CREDENTIAL=/cred/quiet.json HOME=/tmp \
    NEHA_PROVIDER_KEY=chaos-key NEHA_LOG=error neha "$@"
}

model_requests_json() {
  k -n neha-system exec "$model_pod" -- python3 -c \
    'import urllib.request; print(urllib.request.urlopen("http://127.0.0.1:8080/requests", timeout=5).read().decode())'
}

model_request_count() {
  k -n neha-system exec "$model_pod" -- python3 -c \
    'import json, urllib.request; print(len(json.load(urllib.request.urlopen("http://127.0.0.1:8080/requests", timeout=5))["requests"]))'
}

capture_model_calls() {
  local label=$1 expected_foreground=$2 expected_edge=$3 expected_unattended=$4
  local full="$evidence/model-requests-$label.json"
  local slice="$evidence/model-round-$label.json"
  model_requests_json > "$full"
  python3 - "$full" "$model_offset" "$label" "$slice" \
    "$expected_foreground" "$expected_edge" "$expected_unattended" <<'PY'
import json
import sys

(
    full_path,
    offset,
    label,
    slice_path,
    expected_foreground,
    expected_edge,
    expected_unattended,
) = sys.argv[1:]
offset = int(offset)
expected_foreground = int(expected_foreground)
expected_edge = int(expected_edge)
expected_unattended = int(expected_unattended)
requests = json.load(open(full_path))["requests"]
round_requests = requests[offset:]
json.dump(
    {"label": label, "requests": round_requests},
    open(slice_path, "w"),
    indent=2,
)
counts = {"foreground": 0, "edge": 0, "unattended": 0, "other": 0}
for item in round_requests:
    marker = item.get("marker", "other")
    counts[marker] = counts.get(marker, 0) + 1
if counts["foreground"] != expected_foreground:
    raise SystemExit(
        f"{label}: expected {expected_foreground} foreground Model requests, "
        f"found {counts['foreground']}"
    )
if counts["edge"] != expected_edge:
    raise SystemExit(
        f"{label}: expected {expected_edge} edge-rollout Model requests, "
        f"found {counts['edge']}"
    )
if counts["unattended"] != expected_unattended:
    raise SystemExit(
        f"{label}: expected {expected_unattended} unattended Model requests, "
        f"found {counts['unattended']}"
    )
if counts["other"] != 0:
    raise SystemExit(f"{label}: unexpected Model requests: {counts['other']}")
for item in round_requests:
    if item.get("answered_at_ms") is None or item.get("error"):
        raise SystemExit(f"{label}: an unanswered Model request: {item}")
answered = {}
for item in round_requests:
    answered.setdefault(item["fingerprint"], []).append(item)
repeated = {
    fingerprint: len(items)
    for fingerprint, items in answered.items()
    if len(items) > 1
}
if repeated:
    raise SystemExit(
        f"{label}: a completed Model request body was repeated: {repeated}"
    )
print(
    f"{label}: {counts['foreground']} foreground + {counts['edge']} edge + "
    f"{counts['unattended']} unattended Model requests, "
    "no repeated completed request"
)
PY
  model_offset=$(python3 - "$full" <<'PY'
import json
import sys

print(len(json.load(open(sys.argv[1]))["requests"]))
PY
  )
}

wait_for_pod_ready() {
  local name=$1 namespace=$2 attempts=${3:-240} phase ready
  for _ in $(seq 1 "$attempts"); do
    phase=$(k -n "$namespace" get pod "$name" -o jsonpath='{.status.phase}' 2>/dev/null || true)
    ready=$(k -n "$namespace" get pod "$name" -o jsonpath='{.status.conditions[?(@.type=="Ready")].status}' 2>/dev/null || true)
    if [[ "$phase" == "Running" && "$ready" == "True" ]]; then
      return 0
    fi
    sleep 0.5
  done
  echo "pod $namespace/$name did not become Ready" >&2
  return 1
}

wait_for_worker() {
  wait_for_pod_ready "neha-worker-$1" neha-workers 360
}

create_bot() {
  local command=$1 name=$2 out
  out=$("$command" bot create "$name" --computer hosted)
  printf '%s\n' "$out" >&2
  printf '%s\n' "$out" | python3 -c '
import re
import sys
text = sys.stdin.read()
bot = re.search(r"Created Bot\s+([0-9a-f-]{36})", text)
chat = re.search(r"Chat:\s*([0-9a-f-]{36})", text)
computer = re.search(r"Computer:\s*([0-9a-f-]{36})", text)
if not (bot and chat and computer):
    raise SystemExit("bot create did not name its Bot, Chat, and Computer")
print(bot.group(1), chat.group(1), computer.group(1))
'
}

send_run() {
  local command=$1 bot=$2 text=$3 out
  # Always pass `--queue` so the concurrent WS writer's `steer`/`queue`
  # toggles can never steer an existing chaos Run instead of starting a new one.
  out=$("$command" chat send --bot "$bot" --no-wait --queue "$text")
  printf '%s\n' "$out" >&2
  printf '%s\n' "$out" | python3 -c '
import re
import sys
match = re.search(r"queued\s+\(position\s+\d+\)\s+run\s+([0-9a-f-]{36})", sys.stdin.read())
if match is None:
    raise SystemExit("neha chat send did not queue a Run")
print(match.group(1))
'
}

wait_run_state() {
  local command=$1 run=$2 out=$3 want=$4
  for _ in $(seq 1 $((run_timeout * 2))); do
    if "$command" run show "$run" --json > "$out" 2>/dev/null; then
      if python3 - "$out" "$want" <<'PY'
import json
import sys

data = json.load(open(sys.argv[1]))
status = data.get("run", {}).get("status")
actions = sum(len(step.get("actions", [])) for step in data.get("steps", []))
want = sys.argv[2]
if want == "action":
    raise SystemExit(0 if actions else 1)
if want == "active":
    raise SystemExit(0 if status in {"queued", "running", "waiting"} else 1)
if want == "running":
    raise SystemExit(0 if status == "running" else 1)
if want == "done":
    raise SystemExit(0 if status in {"succeeded", "failed", "cancelled"} else 1)
raise SystemExit(1)
PY
      then
        return 0
      fi
    fi
    sleep 0.5
  done
  echo "Run $run never reached $want" >&2
  return 1
}

wait_run_action_db() {
  local run=$1 action_count
  for _ in $(seq 1 $((run_timeout * 2))); do
    action_count=$(sql "SELECT COUNT(*) FROM run_actions WHERE run_id = '$run'")
    if [[ -n "$action_count" && "$action_count" -gt 0 ]]; then
      return 0
    fi
    sleep 0.5
  done
  echo "Run $run never recorded an Action in run_actions" >&2
  return 1
}

assert_run_trace() {
  local command=$1 run=$2 label=$3 marker=$4 out=$5
  local expected_steps=$6 expected_actions=$7
  wait_run_state "$command" "$run" "$out" done
  python3 - "$out" "$label" "$marker" "$expected_steps" "$expected_actions" <<'PY'
import json
import sys

path, label, marker, expected_steps, expected_actions = sys.argv[1:]
expected_steps = int(expected_steps)
expected_actions = int(expected_actions)
data = json.load(open(path))
run = data["run"]
if run["status"] != "succeeded":
    raise SystemExit(f"{label}: Run {run['run']} ended {run['status']}: {run.get('error')}")
steps = data.get("steps") or []
if len(steps) != expected_steps:
    raise SystemExit(
        f"{label}: expected {expected_steps} Model steps, found {len(steps)}"
    )
actions = [action for step in steps for action in step.get("actions", [])]
if len(actions) != expected_actions:
    raise SystemExit(
        f"{label}: expected {expected_actions} Actions, found {len(actions)}"
    )
for action in actions:
    if action["status"] != "succeeded" or action.get("exit_code") != 0:
        raise SystemExit(
            f"{label}: Action ended {action['status']} exit {action.get('exit_code')}"
        )
text = "\n".join(
    (action.get("output") or {}).get("text") or "" for action in actions
)
if marker not in text:
    raise SystemExit(f"{label}: Action output lacks {marker}: {text[:200]}")
print(
    f"{label}: {run['run']} succeeded with {expected_steps} Model steps "
    f"and {expected_actions} Actions."
)
PY
}

start_lease_watch() {
  local label=$1 owner=$2 space=$3
  shift 3
  local runs_csv IFS=,
  runs_csv="$*"
  local ready="$run_tmp/lease-$label-ready"
  rm -f "$ready"
  python3 "$run_tmp/lease_watch.py" --docker "$docker_bin" --pg "$pg_name" \
    --space-id "$space" --old-owner "$owner" --runs "$runs_csv" \
    --stop-file "$run_tmp/lease-$label.stop" \
    --json-out "$evidence/lease-$label.json" --ready-file "$ready" \
    --timeout 600 &
  lease_pid=$!
  local attempt
  for attempt in $(seq 1 100); do
    if [[ -f "$ready" ]]; then
      return 0
    fi
    if ! kill -0 "$lease_pid" 2>/dev/null; then
      echo "the lease watcher for $space exited before it was ready" >&2
      wait "$lease_pid" || true
      lease_pid=
      return 1
    fi
    sleep 0.1
  done
  echo "the lease watcher for $space did not become ready" >&2
  return 1
}

assert_lease_gate() {
  local label=$1 unattended=$2
  python3 - "$evidence/lease-$label.json" "$unattended" "$resume_budget_ms" <<'PY'
import json
import sys

path, unattended, budget = sys.argv[1], sys.argv[2], int(sys.argv[3])
evidence = json.load(open(path))
if not evidence.get("completed"):
    raise SystemExit(f"lease watch did not complete: {evidence}")
if evidence.get("released_at_ms") is None:
    raise SystemExit(f"the Space lease was never released: {evidence}")
claimed = evidence.get("claimed_at_ms")
claim_ms = evidence.get("claim_ms")
if claimed is None or claim_ms is None:
    raise SystemExit(f"the Space lease was not reclaimed: {evidence}")
if claim_ms > budget:
    raise SystemExit(
        f"the new Owner claimed {claim_ms}ms after the release "
        f"(budget {budget}ms)"
    )
item = evidence["runs"][unattended]
if item.get("completed_before_release"):
    raise SystemExit(f"the unattended Run ended before the handover: {item}")
if item.get("resume_ms") is None or item["resume_ms"] > budget:
    raise SystemExit(
        f"the unattended Run resumed {item.get('resume_ms')}ms after the "
        f"release (budget {budget}ms)"
    )
print(
    f"lease gate {unattended}: release->claim {claim_ms}ms, "
    f"release->resume {item['resume_ms']}ms"
)
PY
}

build_credential() {
  local host_path=$1 space_path=$2 cookie_path=$3 space_id=$4 address=$5
  python3 - "$host_path" "$space_path" "$cookie_path" "$space_id" "$address" \
    "$chaos_domain" <<'PY'
import json
import sys

host_path, space_path, cookie_path, space_id, address, domain = sys.argv[1:]
host = json.load(open(host_path))
space = json.load(open(space_path))
cookie = open(cookie_path, encoding="utf-8").read().strip()
token = cookie.split("=", 1)[1]
root_url = f"http://{domain}:7337"
space_url = f"http://{address}.{domain}:7337"
account = space.get("account", space)
print(
    json.dumps(
        {
            "version": 1,
            "kind": "host",
            "url": root_url,
            "token": token,
            "account": {
                "id": host["id"],
                "email": host.get("email"),
                "display_name": host["display_name"],
                "is_operator": host.get("is_operator", True),
            },
            "space_id": space_id,
            "spaces": [
                {
                    "id": space_id,
                    "address": address,
                    "name": "Chaos",
                    "url": space_url,
                    "role": "owner",
                    "local_user_id": account.get("id"),
                }
            ],
        }
    )
)
PY
}

start_acceptance_harness() {
  gateway_ip=$(k -n neha-system get service neha-gateway -o jsonpath='{.spec.clusterIP}')
  [[ -n "$gateway_ip" ]]
  cli_root_host="$chaos_domain:7337"
  cli_space_host="home.$chaos_domain:7337"

  curl -fsS --max-time 10 -H "Host: $root_authority" -H "Cookie: $host_cookie" \
    "http://127.0.0.1:$gateway_port/api/host/me" -o "$run_tmp/host-me.json"
  curl -fsS --max-time 10 --resolve "home.$chaos_domain:$gateway_port:127.0.0.1" \
    -H "Host: home.$chaos_domain:$public_port" \
    -H "Authorization: Bearer $token" \
    "http://home.$chaos_domain:$gateway_port/api/me" -o "$run_tmp/space-me.json"
  printf '%s' "$host_cookie" > "$run_tmp/host.cookie"
  chmod 600 "$run_tmp/host.cookie"
  build_credential "$run_tmp/host-me.json" "$run_tmp/space-me.json" \
    "$run_tmp/host.cookie" "$space_id" "$space_address" \
    > "$run_tmp/credential.json"
  chmod 600 "$run_tmp/credential.json"
  build_credential "$run_tmp/host-me.json" "$run_tmp/quiet-me.json" \
    "$run_tmp/host.cookie" "$quiet_space_id" "$quiet_address" \
    > "$run_tmp/quiet.json"
  chmod 600 "$run_tmp/quiet.json"
  local configmap_args=(
    --from-file=credential.json="$run_tmp/credential.json"
    --from-file=quiet.json="$run_tmp/quiet.json"
  )
  k -n neha-system delete pod "$cli_pod" --ignore-not-found --wait=true >/dev/null
  k -n neha-system create configmap "$credential_name" \
    "${configmap_args[@]}" \
    --dry-run=client -o yaml | k apply -f - >/dev/null
  k -n neha-system create configmap "$model_name" \
    --from-file=model.py="$run_tmp/model.py" \
    --dry-run=client -o yaml | k apply -f - >/dev/null
  k apply -f - <<YAML
apiVersion: v1
kind: Pod
metadata:
  name: $cli_pod
  namespace: neha-system
  labels:
    app.kubernetes.io/name: neha-chaos-cli
    app.kubernetes.io/part-of: neha
    neha.chaos/run: "$run_id"
spec:
  automountServiceAccountToken: false
  restartPolicy: Never
  securityContext:
    runAsNonRoot: true
    runAsUser: 10001
    runAsGroup: 10001
    seccompProfile:
      type: RuntimeDefault
  nodeSelector:
    node-role.kubernetes.io/control-plane: ""
  tolerations:
    - key: node-role.kubernetes.io/control-plane
      operator: Exists
      effect: NoSchedule
  hostAliases:
    - ip: $gateway_ip
      hostnames:
        - $chaos_domain
        - home.$chaos_domain
        - quiet.$chaos_domain
  containers:
    - name: cli
      image: $space_image
      imagePullPolicy: IfNotPresent
      command: ["sleep", "infinity"]
      securityContext:
        allowPrivilegeEscalation: false
        capabilities:
          drop: ["ALL"]
        privileged: false
        readOnlyRootFilesystem: true
      env:
        - name: NEHA_CREDENTIAL
          value: /cred/credential.json
        - name: HOME
          value: /tmp
        - name: NEHA_PROVIDER_KEY
          value: chaos-key
        - name: NEHA_LOG
          value: error
      volumeMounts:
        - name: credential
          mountPath: /cred
          readOnly: true
        - name: tmp
          mountPath: /tmp
  volumes:
    - name: credential
      configMap:
        name: $credential_name
    - name: tmp
      emptyDir:
        sizeLimit: 64Mi
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: $model_name
  namespace: neha-system
  labels:
    app.kubernetes.io/name: neha-chaos-model
    app.kubernetes.io/part-of: neha
    neha.chaos/run: "$run_id"
spec:
  replicas: 1
  selector:
    matchLabels:
      app.kubernetes.io/name: neha-chaos-model
  template:
    metadata:
      labels:
        app.kubernetes.io/name: neha-chaos-model
        app.kubernetes.io/part-of: neha
        neha.chaos/run: "$run_id"
    spec:
      automountServiceAccountToken: false
      securityContext:
        runAsNonRoot: true
        runAsUser: 10001
        runAsGroup: 10001
        seccompProfile:
          type: RuntimeDefault
      nodeSelector:
        node-role.kubernetes.io/control-plane: ""
      tolerations:
        - key: node-role.kubernetes.io/control-plane
          operator: Exists
          effect: NoSchedule
      containers:
        - name: model
          image: $space_image
          imagePullPolicy: IfNotPresent
          command: ["python3", "/app/model.py"]
          securityContext:
            allowPrivilegeEscalation: false
            capabilities:
              drop: ["ALL"]
            privileged: false
            readOnlyRootFilesystem: true
          env:
            - name: PORT
              value: "8080"
          ports:
            - name: http
              containerPort: 8080
          volumeMounts:
            - name: model
              mountPath: /app
              readOnly: true
      volumes:
        - name: model
          configMap:
            name: $model_name
---
apiVersion: v1
kind: Service
metadata:
  name: $model_name
  namespace: neha-system
  labels:
    app.kubernetes.io/name: neha-chaos-model
    neha.chaos/run: "$run_id"
spec:
  selector:
    app.kubernetes.io/name: neha-chaos-model
  ports:
    - name: http
      port: 8080
      targetPort: http
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: neha-chaos-model-egress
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
              app.kubernetes.io/name: neha-chaos-model
      ports:
        - protocol: TCP
          port: 8080
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: neha-chaos-model-ingress
  namespace: neha-system
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: neha-chaos-model
  policyTypes: ["Ingress"]
  ingress:
    - from:
        - podSelector:
            matchLabels:
              app.kubernetes.io/name: neha-space
      ports:
        - protocol: TCP
          port: 8080
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: neha-chaos-cli-egress
  namespace: neha-system
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: neha-chaos-cli
  policyTypes: ["Egress"]
  egress:
    - to:
        - podSelector:
            matchLabels:
              app.kubernetes.io/name: neha-gateway
      ports:
        - protocol: TCP
          port: 7337
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: neha-chaos-cli-gateway-ingress
  namespace: neha-system
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: neha-gateway
  policyTypes: ["Ingress"]
  ingress:
    - from:
        - podSelector:
            matchLabels:
              app.kubernetes.io/name: neha-chaos-cli
      ports:
        - protocol: TCP
          port: 7337
YAML
  k -n neha-system rollout status "deployment/$model_name" --timeout=120s
  wait_for_pod_ready "$cli_pod" neha-system 240
  model_pod=$(k -n neha-system get pods -l app.kubernetes.io/name=neha-chaos-model \
    -o jsonpath='{.items[0].metadata.name}')
  [[ -n "$model_pod" ]]
  wait_for_pod_ready "$model_pod" neha-system 240
  k -n neha-system exec -i "$cli_pod" -- sh -c 'cat > /tmp/ws_client.py' \
    < "$run_tmp/ws_client.py"
  k -n neha-system exec -i "$cli_pod" -- sh -c 'cat > /tmp/http_sampler.py' \
    < "$run_tmp/http_sampler.py"

  local model_provider_id model_id quiet_model_provider_id quiet_model_id
  cli provider add \
    --base-url "http://$model_name.neha-system.svc.cluster.local:8080/v1" \
    --protocol chat-completions --model chaos-model --default-model chaos-model \
    | tee "$evidence/provider-add.txt"
  model_provider_id=$(python3 - "$evidence/provider-add.txt" <<'PY'
import re
import sys
text = open(sys.argv[1], encoding="utf-8").read()
match = re.search(r"Connected Provider\s+([0-9a-f-]{36})", text)
if not match:
    raise SystemExit("Provider add did not report a Provider")
print(match.group(1))
PY
)
  cli model list --json | tee "$evidence/model-list.txt"
  model_id=$(python3 - "$evidence/model-list.txt" "$model_provider_id" <<'PY'
import json
import sys
models = json.load(open(sys.argv[1], encoding="utf-8"))
provider, name = sys.argv[2], "chaos-model"
matches = [model["id"] for model in models if model.get("provider") == provider and model.get("name") == name]
if len(matches) != 1:
    raise SystemExit(f"expected one {name} Model for Provider {provider}, found {matches}")
print(matches[0])
PY
)
  cli model set "$model_id" --context-limit 8192 --max-output 1024 \
    | tee "$evidence/model-set.txt"
  cli preference approval-mode never-ask | tee "$evidence/preference.txt"

  local bot_line run
  bot_line=$(create_bot cli "Chaos Foreground")
  read -r bot_foreground chat_foreground computer_foreground <<< "$bot_line"
  [[ -n "$bot_foreground" ]]
  cli_quiet provider add \
    --base-url "http://$model_name.neha-system.svc.cluster.local:8080/v1" \
    --protocol chat-completions --model chaos-model --default-model chaos-model \
    | tee "$evidence/provider-add-quiet.txt"
  quiet_model_provider_id=$(python3 - "$evidence/provider-add-quiet.txt" <<'PY'
import re
import sys
text = open(sys.argv[1], encoding="utf-8").read()
match = re.search(r"Connected Provider\s+([0-9a-f-]{36})", text)
if not match:
    raise SystemExit("Provider add did not report a Provider")
print(match.group(1))
PY
)
  cli_quiet model list --json | tee "$evidence/model-list-quiet.txt"
  quiet_model_id=$(python3 - "$evidence/model-list-quiet.txt" "$quiet_model_provider_id" <<'PY'
import json
import sys
models = json.load(open(sys.argv[1], encoding="utf-8"))
provider, name = sys.argv[2], "chaos-model"
matches = [model["id"] for model in models if model.get("provider") == provider and model.get("name") == name]
if len(matches) != 1:
    raise SystemExit(f"expected one {name} Model for Provider {provider}, found {matches}")
print(matches[0])
PY
)
  cli_quiet model set "$quiet_model_id" --context-limit 8192 --max-output 1024 \
    | tee "$evidence/model-set-quiet.txt"
  cli_quiet preference approval-mode never-ask \
    | tee "$evidence/preference-quiet.txt"
  bot_line=$(create_bot cli_quiet "Chaos Unattended")
  read -r bot_unattended chat_unattended computer_unattended <<< "$bot_line"
  [[ -n "$bot_unattended" ]]

  run=$(send_run cli "$bot_foreground" "CHAOS_SHELL: echo chaos-warmup-ok")
  wait_run_state cli "$run" "$run_tmp/warmup-foreground.json" done
  python3 - "$run_tmp/warmup-foreground.json" <<'PY'
import json
import sys

data = json.load(open(sys.argv[1]))
assert data["run"]["status"] == "succeeded", data["run"]
PY
  wait_for_worker "$computer_foreground"
  run=$(send_run cli_quiet "$bot_unattended" "CHAOS_SHELL: echo chaos-warmup-ok")
  wait_run_state cli_quiet "$run" "$run_tmp/warmup-unattended.json" done
  python3 - "$run_tmp/warmup-unattended.json" <<'PY'
import json
import sys

data = json.load(open(sys.argv[1]))
assert data["run"]["status"] == "succeeded", data["run"]
PY
  wait_for_worker "$computer_unattended"
  model_offset=$(model_request_count)
  printf 'model_requests=%s\n' "$model_offset" > "$evidence/model-baseline.txt"
  worker_foreground_pod="neha-worker-$computer_foreground"
  worker_uid_before=$(k -n neha-workers get pod "$worker_foreground_pod" \
    -o jsonpath='{.metadata.uid}')
  worker_image_before=$(k -n neha-workers get pod "$worker_foreground_pod" \
    -o jsonpath='{.spec.containers[0].image}')
  [[ -n "$worker_uid_before" ]]
  printf 'pod=%s\nuid=%s\nimage=%s\n' \
    "$worker_foreground_pod" "$worker_uid_before" "$worker_image_before" \
    > "$evidence/worker-before.txt"
  [[ "$worker_image_before" == "$worker_image" ]]
}

run_protocol_probe() {
  local label=$1 versions
  versions="$min_protocol_version,$protocol_version,$((protocol_version + 1)),$((min_protocol_version - 1))"
  k -n neha-system exec "$cli_pod" -- python3 /tmp/ws_client.py \
    --ip "$gateway_ip" --port 7337 --host "$cli_space_host" \
    --version "$protocol_version" --min-version "$min_protocol_version" \
    "${space_auth[@]}" --stop-file /tmp/no-stop \
    --json-out "/tmp/protocol-$label.json" --probe-versions "$versions"
  k -n neha-system exec "$cli_pod" -- cat "/tmp/protocol-$label.json" \
    > "$evidence/protocol-$label.json"
  python3 - "$evidence/protocol-$label.json" "$min_protocol_version" \
    "$protocol_version" "$label" <<'PY'
import json
import sys

path, minimum, current, label = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
probes = json.load(open(path))["probes"]
for probe in probes:
    version = probe["version"]
    if minimum <= version <= current:
        assert probe.get("outcome") == "hello", probe
        assert probe.get("server_version") == version, probe
    else:
        assert probe.get("outcome") == "protocol_error", probe
        assert probe.get("code") == "unsupported_version", probe
print(f"protocol window {minimum}..={current} held {label}")
PY
}

start_acceptance_loads() {
  rm -f "$run_tmp/ws-stop" "$run_tmp/http-stop"
  k -n neha-system exec "$cli_pod" -- python3 /tmp/ws_client.py \
    --ip "$gateway_ip" --port 7337 --host "$cli_space_host" \
    --version "$protocol_version" --min-version "$min_protocol_version" \
    "${space_auth[@]}" --writer-ms 200 \
    --stop-file /tmp/ws-stop --json-out /tmp/ws.json --ready-file /tmp/ws-ready \
    --timeout 2400 \
    > "$evidence/ws-client.log" 2>&1 &
  ws_pid=$!
  k -n neha-system exec "$cli_pod" -- python3 /tmp/http_sampler.py \
    --ip "$gateway_ip" --port 7337 --root-host "$cli_root_host" \
    --space-host "$cli_space_host" "${space_auth[@]}" \
    --cookie "$host_cookie" --chat "$chat_foreground" \
    --interval-ms 200 --stop-file /tmp/http-stop \
    --json-out /tmp/http.json --ready-file /tmp/http-ready --timeout 2400 \
    > "$evidence/http-sampler.log" 2>&1 &
  http_pid=$!
  local attempt
  for attempt in $(seq 1 150); do
    if k -n neha-system exec "$cli_pod" -- \
      sh -c 'test -f /tmp/ws-ready && test -f /tmp/http-ready' >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.2
  done
  echo "the acceptance loads did not become ready" >&2
  return 1
}

stop_acceptance_loads() {
  k -n neha-system exec "$cli_pod" -- touch /tmp/ws-stop /tmp/http-stop
  local ws_status=0 http_status=0
  wait "$ws_pid" || ws_status=$?
  wait "$http_pid" || http_status=$?
  ws_pid=
  http_pid=
  printf 'ws_exit=%s\nhttp_exit=%s\n' "$ws_status" "$http_status" \
    > "$evidence/load-status.txt"
  if ! k -n neha-system exec "$cli_pod" -- cat /tmp/ws.json \
    > "$evidence/ws-client.json" 2>/dev/null; then
    rm -f "$evidence/ws-client.json"
  fi
  if ! k -n neha-system exec "$cli_pod" -- cat /tmp/http.json \
    > "$evidence/http-sampler.json" 2>/dev/null; then
    rm -f "$evidence/http-sampler.json"
  fi
}

run_round() {
  local label=$1 rollout=$2 assert_quiet=${3:-1}
  local owner start_ms unattended foreground
  local expected_foreground=2 expected_unattended=3
  round_label=$label
  round_expected_edge=0
  round_handover_required=1
  unattended=$(send_run cli_quiet "$bot_unattended" \
    "CHAOS_ACTIONS: 2 CHAOS_SHELL: sleep $unattended_action_seconds && echo chaos-unattended-ok")
  printf '%s\n' "$unattended" > "$run_tmp/$label-unattended"
  # The quiet Space must have zero online clients before the measured
  # handover; observe its Action from the projection, not a CLI poll.
  wait_run_action_db "$unattended"
  if [[ $assert_quiet == 1 ]]; then
    owner=$(current_owner "$quiet_space_id")
    [[ -n "$owner" ]]
    start_lease_watch "$label" "$owner" "$quiet_space_id" "$unattended"
  fi
  foreground=$(send_run cli "$bot_foreground" \
    "CHAOS_SLOW_MS: $foreground_model_ms CHAOS_SHELL: printf 'chaos-bot-cli-callback\n' > /workspace/chaos-callback.txt && neha chat send --file /workspace/chaos-callback.txt 'chaos-bot-cli-callback' && echo chaos-foreground-ok")
  round_foreground=$foreground
  printf '%s\n' "$foreground" > "$run_tmp/$label-foreground"
  wait_run_state cli "$foreground" "$run_tmp/$label-foreground.json" active
  start_ms=$(now_ms)
  "$rollout"
  # The quiet-Space observer is DB-only and runs before any client command
  # against that Space: a CLI status poll is itself a client and could wake it.
  if [[ $assert_quiet == 1 ]]; then
    touch "$run_tmp/lease-$label.stop"
    wait "$lease_pid" || true
    lease_pid=
    assert_lease_gate "$label" "$unattended"
  fi
  assert_run_trace cli_quiet "$unattended" "$label-unattended" \
    chaos-unattended-ok "$evidence/run-$label-unattended.json" 3 2
  assert_run_trace cli "$foreground" "$label-foreground" chaos-foreground-ok \
    "$evidence/run-$label-foreground.json" 2 1
  capture_model_calls "$label" "$expected_foreground" "$round_expected_edge" "$expected_unattended"
  printf '%s,%s,%s,%s\n' "$label" "$start_ms" "$(now_ms)" "$round_handover_required" \
    >> "$run_tmp/round-windows.csv"
}

# The chaotic rolling update below starts and ends on the PR-2
# leader-election build: both Supervisor Pods participate in the Lease, so the
# Supervisor rolling update is safe. It does not cover the first migration
# from a pre-election Supervisor, which requires scaling the old Deployment to
# zero first (see docs/cluster.md).
run_edge_overlap() {
  local rollout_fn=$1
  local edge_run
  # Wait for the Space-rollout foreground Run to complete on the new Owner so
  # `edge_run` enters its slow Model call immediately rather than queueing
  # behind it, then overlap `edge_run` (plus the continuous WS writer, HTTP
  # sampler, and surviving Worker Pod) across the Supervisor rolling update,
  # Host, and Gateway rollouts, finishing with a Bot CLI callback through the
  # new Gateway.
  wait_run_state cli "$round_foreground" "$run_tmp/$round_label-foreground-done.json" done
  edge_run=$(send_run cli "$bot_foreground" \
    "CHAOS_EDGE: $round_label CHAOS_SLOW_MS: $edge_model_ms CHAOS_SHELL: printf 'chaos-edge-callback\n' > /workspace/chaos-edge.txt && neha chat send --file /workspace/chaos-edge.txt 'chaos-edge-callback' && echo chaos-edge-ok")
  printf '%s\n' "$edge_run" > "$run_tmp/$round_label-edge"
  wait_run_state cli "$edge_run" "$run_tmp/$round_label-edge.json" running
  "$rollout_fn"
  assert_run_trace cli "$edge_run" "$round_label-edge" chaos-edge-ok \
    "$evidence/run-$round_label-edge.json" 2 1
  round_expected_edge=2
}

rollout_upgrade_edge() {
  k apply -f "$run_tmp/release-2-edge.yaml"
  for deployment in neha-supervisor neha-host neha-gateway; do
    k -n neha-system rollout status "deployment/$deployment" --timeout="$rollout_timeout" \
      | tee -a "$evidence/rollout-upgrade-edge.txt"
  done
}

rollout_upgrade() {
  k apply -f "$run_tmp/release-2-space.yaml"
  k -n neha-system rollout status deployment/neha-space --timeout="$rollout_timeout" \
    | tee "$evidence/rollout-upgrade-space.txt"
  run_edge_overlap rollout_upgrade_edge
}

rollout_rollback_edge() {
  k -n neha-system rollout undo deployment/neha-supervisor
  k -n neha-system rollout status deployment/neha-supervisor --timeout="$rollout_timeout" \
    | tee -a "$evidence/rollout-rollback-edge.txt"
  k -n neha-system rollout undo deployment/neha-host
  k -n neha-system rollout undo deployment/neha-gateway
  k -n neha-system rollout status deployment/neha-host --timeout="$rollout_timeout" \
    | tee -a "$evidence/rollout-rollback-edge.txt"
  k -n neha-system rollout status deployment/neha-gateway --timeout="$rollout_timeout" \
    | tee -a "$evidence/rollout-rollback-edge.txt"
}

rollout_rollback() {
  k -n neha-system rollout undo deployment/neha-space
  k -n neha-system rollout status deployment/neha-space --timeout="$rollout_timeout" \
    | tee "$evidence/rollout-rollback-space.txt"
  run_edge_overlap rollout_rollback_edge
}

pod_for_owner() {
  local space=$1 owner=$2 addr ip
  addr=$(sql "SELECT pod_addr FROM cluster_nodes WHERE pod_id = '$owner'")
  [[ -n "$addr" ]] || return 1
  ip=${addr%:*}
  k -n neha-system get pods -l app.kubernetes.io/name=neha-space -o json \
    | python3 -c 'import json,sys
data = json.load(sys.stdin)
print(next(p["metadata"]["name"] for p in data["items"] if p["status"].get("podIP") == sys.argv[1]))' "$ip"
}

wait_space_replicas_ready() {
  local desired ready
  desired=$(k -n neha-system get deployment neha-space -o jsonpath='{.spec.replicas}')
  for _ in $(seq 1 240); do
    ready=$(k -n neha-system get deployment neha-space -o jsonpath='{.status.readyReplicas}')
    if [[ "${ready:-0}" == "$desired" ]]; then
      return 0
    fi
    sleep 0.5
  done
  echo "neha-space did not restore $desired Ready replicas (ready=${ready:-0})" >&2
  return 1
}

drain_owner_node() {
  local node=$1 space=$2 old_owner=$3 old_pod=$4 rto_suffix=$5
  local rto_ms
  drained_node=$node
  rm -f "$run_tmp/drain-rto-ms" "$evidence/rto${rto_suffix}.txt"
  # Observe replacement ownership concurrently with `kubectl drain`: on a node
  # holding multiple Space Pods, `kubectl drain` continues evicting unrelated
  # Space Pods one-by-one against the PDB long after `$old_pod` has already
  # handed off `$space`.
  (
    local kill_at new_owner="" new_addr="" new_ip="" ready="" measured=""
    while k -n neha-system get pod "$old_pod" >/dev/null 2>&1; do
      sleep 0.1
    done
    kill_at=$(date +%s%3N)
    for _ in $(seq 1 300); do
      new_owner=$(current_owner "$space")
      if [[ -n "$new_owner" && "$new_owner" != "$old_owner" ]]; then
        new_addr=$(sql "SELECT pod_addr FROM cluster_nodes WHERE pod_id = '$new_owner'")
        new_ip=${new_addr%:*}
        ready=$(k -n neha-system get pods -l app.kubernetes.io/name=neha-space -o json \
          | python3 -c 'import json,sys
data = json.load(sys.stdin)
print(any(
    p["status"].get("podIP") == sys.argv[1]
    and any(c["type"] == "Ready" and c["status"] == "True" for c in p["status"].get("conditions", []))
    for p in data["items"]
))' "$new_ip")
        if [[ "$ready" == True ]]; then
          measured=$(( $(date +%s%3N) - kill_at ))
          break
        fi
      fi
      sleep 0.1
    done
    if [[ -z "$measured" ]]; then
      echo "No Ready replacement Owner for $space: old=$old_owner new=${new_owner:-none}" >&2
      exit 1
    fi
    printf 'target_space=%s\nold_owner=%s\nnew_owner=%s\nnew_addr=%s\ndrained_node=%s\nrto_ms=%s\n' \
      "$space" "$old_owner" "$new_owner" "$new_addr" "$node" "$measured" \
      > "$evidence/rto${rto_suffix}.txt"
    printf '%s\n' "$measured" > "$run_tmp/drain-rto-ms"
  ) &
  delete_watch_pid=$!
  # The Kind local-path Worker PVC is bound to its node, so a full node drain
  # would leave the replacement Worker Pending. Evict just the Space pods that
  # the handover gate measures; a production drain with a zonal PVC moves the
  # Worker inside its availability zone instead.
  k drain "$node" --ignore-daemonsets --delete-emptydir-data \
    --pod-selector='app.kubernetes.io/name=neha-space' --timeout=300s \
    | tee -a "$evidence/drain.txt"
  wait "$delete_watch_pid"
  delete_watch_pid=
  rto_ms=$(cat "$run_tmp/drain-rto-ms")
  [[ -n "$rto_ms" && $rto_ms -le 16000 ]]
  k uncordon "$node" | tee -a "$evidence/drain.txt"
  drained_node=
  wait_space_replicas_ready
}

rollout_drain() {
  local target_space=$quiet_space_id
  local target_owner target_pod target_node
  local home_owner home_pod home_node home_owner_after
  target_owner=$(current_owner "$target_space")
  [[ -n "$target_owner" ]]
  target_pod=$(pod_for_owner "$target_space" "$target_owner")
  [[ -n "$target_pod" ]]
  target_node=$(k -n neha-system get pod "$target_pod" -o jsonpath='{.spec.nodeName}')
  [[ -n "$target_node" ]]
  home_owner=$(current_owner "$space_id")
  [[ -n "$home_owner" ]]
  home_pod=$(pod_for_owner "$space_id" "$home_owner")
  [[ -n "$home_pod" ]]
  home_node=$(k -n neha-system get pod "$home_pod" -o jsonpath='{.spec.nodeName}')
  [[ -n "$home_node" ]]
  round_handover_required=1
  : > "$evidence/drain.txt"
  printf 'home_owner=%s\nhome_pod=%s\nhome_node=%s\nquiet_owner=%s\nquiet_pod=%s\nquiet_node=%s\n' \
    "$home_owner" "$home_pod" "$home_node" "$target_owner" "$target_pod" "$target_node" \
    > "$evidence/drain-placement.txt"
  drain_owner_node "$target_node" "$target_space" "$target_owner" "$target_pod" ""
  # When Home and Quiet sit on different worker nodes, drain Home's owner node
  # next (after restoring all replicas so the Space PDB allows eviction) so
  # both handover gates are verified in every run.
  if [[ "$home_node" != "$target_node" ]]; then
    home_owner_after=$(current_owner "$space_id")
    if [[ "$home_owner_after" == "$home_owner" ]]; then
      home_pod=$(pod_for_owner "$space_id" "$home_owner_after")
      home_node=$(k -n neha-system get pod "$home_pod" -o jsonpath='{.spec.nodeName}')
      drain_owner_node "$home_node" "$space_id" "$home_owner_after" "$home_pod" "-home"
    fi
  fi
}

assert_worker_survived() {
  local label=$1 uid image
  uid=$(k -n neha-workers get pod "$worker_foreground_pod" \
    -o jsonpath='{.metadata.uid}')
  image=$(k -n neha-workers get pod "$worker_foreground_pod" \
    -o jsonpath='{.spec.containers[0].image}')
  [[ "$uid" == "$worker_uid_before" ]]
  [[ "$image" == "$worker_image" ]]
  printf 'pod=%s\nuid=%s\nimage=%s\n' "$worker_foreground_pod" "$uid" "$image" \
    > "$evidence/worker-$label.txt"
  echo "running Worker Pod survived $label without a recreate"
}

assert_seamless_release_gates() {
  python3 - "$evidence/ws-client.json" "$evidence/http-sampler.json" \
    "$run_tmp/round-windows.csv" "$handover_budget_ms" \
    "$evidence/gates.json" <<'PY'
import json
import sys
from pathlib import Path

ws_path, http_path, windows_path, budget, gates_path = sys.argv[1:]
budget = int(budget)
errors = []


def load_json(path: str, label: str) -> dict:
    try:
        return json.load(open(path))
    except (OSError, json.JSONDecodeError) as error:
        errors.append(f"the {label} evidence is missing or invalid: {error}")
        return {}


ws = load_json(ws_path, "WebSocket client")
http = load_json(http_path, "HTTP sampler")
windows = []
try:
    for line in open(windows_path):
        label, start, end, required = line.strip().split(",")
        windows.append((label, int(start), int(end), required == "1"))
except (OSError, ValueError) as error:
    errors.append(f"the round window evidence is missing or invalid: {error}")

load_status = {}
try:
    for line in open(Path(gates_path).parent / "load-status.txt"):
        key, value = line.strip().split("=", 1)
        load_status[key] = value
except (OSError, ValueError) as error:
    errors.append(f"the load exit status is missing or invalid: {error}")
if load_status.get("ws_exit") != "0":
    errors.append(
        f"the WebSocket client exited {load_status.get('ws_exit', 'missing')}"
    )
if load_status.get("http_exit") != "0":
    errors.append(
        f"the HTTP sampler exited {load_status.get('http_exit', 'missing')}"
    )
if not ws.get("completed"):
    errors.append(f"the WebSocket client did not complete: {ws.get('error')}")
if ws.get("protocol_errors"):
    errors.append(f"protocol errors: {ws['protocol_errors'][:3]}")
if ws.get("command_errors"):
    errors.append(f"command errors: {ws['command_errors'][:3]}")
if ws.get("cursor_expired"):
    errors.append("a cursor expired during a resume")
if ws.get("duplicate_events"):
    errors.append(f"duplicate events: {ws['duplicate_events'][:3]}")
if ws.get("unexpected_closes"):
    errors.append(f"unexpected closes: {ws['unexpected_closes'][:3]}")
if ws.get("unfinished_handovers"):
    errors.append(f"unfinished handovers: {ws['unfinished_handovers'][:3]}")
if ws.get("writer", {}).get("expired"):
    errors.append(f"writer commands timed out: {ws['writer']['expired'][:3]}")
if ws.get("writer", {}).get("sent", 0) < 100:
    errors.append(f"too few writer commands: {ws.get('writer', {}).get('sent')}")

for command in ws.get("writer", {}).get("ids") or []:
    item = (ws.get("writer", {}).get("commands") or {}).get(command, {})
    if item.get("confirmed", 0) < 1:
        errors.append(f"writer command {command} was never confirmed: {item}")
    if item.get("events") != 1:
        errors.append(f"writer command {command} wrote {item.get('events')} events")
    if item.get("errors"):
        errors.append(f"writer command {command} errored: {item}")

handovers = ws.get("handovers") or []
required_rounds = [window for window in windows if window[3]]
if len(handovers) < len(required_rounds):
    errors.append(
        f"expected a handover in every required round, found "
        f"{len(handovers)} handovers"
    )
for handover in handovers:
    if handover.get("close_code") != 1012:
        errors.append(f"a close was not 1012: {handover}")
    value = handover.get("handover_ms")
    if value is None or value > budget:
        errors.append(f"a handover took {value}ms (budget {budget}ms)")
    if handover.get("resume_at_ms") is None:
        errors.append(f"a handover never resumed a cursor: {handover}")
round_handovers = []
for label, start, end, required in windows:
    within = any(
        start - 2000 <= handover.get("close_at_ms", -1) <= end + 2000
        for handover in handovers
    )
    if required and not within:
        errors.append(f"round {label} recorded no 1012 handover window")
    if not required:
        round_handovers.append(
            {
                "label": label,
                "handover": "present" if within else "not_drained",
            }
        )

if http.get("completed") is not True:
    errors.append(f"the HTTP sampler did not complete: {http.get('error')}")
if http.get("error"):
    errors.append(f"the HTTP sampler failed: {http['error']}")
if http.get("visible_errors"):
    errors.append(f"user-visible HTTP errors: {http['visible_errors'][:3]}")
if http.get("total", 0) < 100:
    errors.append(f"too few HTTP samples: {http.get('total')}")
static = http.get("static") or {}
if not static.get("supported"):
    errors.append(f"the required /assets static sample was not served: {static}")
else:
    asset = str(static.get("asset") or "")
    if not asset.startswith("/assets/"):
        errors.append(f"the static sample is not an /assets asset: {asset}")
static_samples = ((http.get("by_kind") or {}).get("static") or {}).get(
    "samples", 0
)
if static_samples < 10:
    errors.append(f"too few static-resource samples: {static_samples}")

model_rounds = {}
for path in sorted(Path(gates_path).parent.glob("model-round-*.json")):
    data = json.load(open(path))
    model_rounds[data["label"]] = len(data.get("requests") or [])

gates = {
    "handover_budget_ms": budget,
    "handovers": handovers,
    "duplicate_events": len(ws.get("duplicate_events") or []),
    "writer_commands": len(ws.get("writer", {}).get("ids") or []),
    "http": {
        "completed": http.get("completed"),
        "error": http.get("error"),
        "samples": http.get("total"),
        "raw_421": http.get("raw_421"),
        "raw_5xx": http.get("raw_5xx"),
        "retried": http.get("retried"),
        "visible_errors": http.get("visible_errors"),
        "static": http.get("static"),
        "static_samples": static_samples,
    },
    "load_status": load_status,
    "rounds": windows,
    "round_handovers": round_handovers,
    "model_rounds": model_rounds,
    "unattended_gate": "client-free Space measured in the upgrade, rollback, and drain rounds",
    "errors": errors,
}
open(gates_path, "w", encoding="utf-8").write(json.dumps(gates, indent=2) + "\n")
if errors:
    for error in errors:
        print(error, file=sys.stderr)
    raise SystemExit("seamless-release gates failed")
print(
    f"seamless-release gates passed: {len(handovers)} handovers "
    f"(max {max((item['handover_ms'] for item in handovers), default=0)}ms), "
    f"{http.get('total')} HTTP samples with "
    f"{http.get('raw_421')} raw 421 and {http.get('raw_5xx')} raw 5xx"
)
PY
}

write_harness_scripts
start_acceptance_harness
run_protocol_probe before
# Gate mapping:
# 1. 0 user-visible errors: the WS client's protocol/command errors and the
#    HTTP sampler's visible_errors after its own 421/502/503 retries.
# 2. at most a 3s handover with no disconnect notice: every 1012 close to
#    hello plus cursor resume is measured; the client notice starts at 3s.
# 3. 0 failed or duplicated work: both Run traces hold exactly the expected
#    Model steps and Actions, and every writer command wrote one event.
# 4. 0 stalled unattended Runs: the lease watcher measures lease release to
#    the first `runs` advance, and the unattended Run must be active.
# A running Worker Pod must also keep its UID and old image across the Space
# and Supervisor rollouts.
start_acceptance_loads
run_round upgrade rollout_upgrade
assert_worker_survived upgrade
run_protocol_probe after
run_round rollback rollout_rollback
assert_worker_survived rollback
run_round drain rollout_drain
stop_acceptance_loads
assert_seamless_release_gates

kill "$watch_pid" 2>/dev/null || true
pkill -TERM -P "$watch_pid" 2>/dev/null || true
watch_pid=

if [[ ${SKIP_CONTRACT:-0} != 1 ]]; then
  current_label=$(sql "SELECT app_version FROM cluster_nodes WHERE app_version IS NOT NULL ORDER BY last_heartbeat DESC LIMIT 1")
  [[ -n "$current_label" ]]
  for _ in $(seq 1 200); do
    old_nodes=$(sql "SELECT COUNT(*) FROM cluster_nodes WHERE last_heartbeat >= now() - interval '15 seconds' AND (app_version IS NULL OR app_version <> '$current_label')")
    [[ "$old_nodes" == 0 ]] && break
    sleep 0.1
  done
  [[ "$old_nodes" == 0 ]]
  k -n neha-system delete job neha-schema-contract --ignore-not-found
  k apply -f "$run_tmp/jobs/neha-schema-contract.yaml"
  k -n neha-system wait --for=condition=complete job/neha-schema-contract --timeout=300s
fi

echo "Cluster chaos completed: seamless-release gates passed."
