#!/usr/bin/env python3
"""Exercise one authenticated root-origin WebSocket across a Space rollout."""

from __future__ import annotations

import argparse
import base64
import http.client
import json
import os
import socket
import struct
import time
from pathlib import Path
from typing import Any


def arguments() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--host", required=True)
    parser.add_argument("--protocol-version", type=int, required=True)
    parser.add_argument("--space-id", required=True)
    parser.add_argument("--account-id", required=True)
    parser.add_argument("--stop-file", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--timeout", type=float, default=180.0)
    return parser.parse_args()


def receive_exact(connection: socket.socket, size: int) -> bytes:
    chunks = bytearray()
    while len(chunks) < size:
        chunk = connection.recv(size - len(chunks))
        if not chunk:
            raise ConnectionError("the WebSocket closed")
        chunks.extend(chunk)
    return bytes(chunks)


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
    connection.sendall(header + masked)


def receive_frame(connection: socket.socket) -> tuple[int, bytes]:
    first, second = receive_exact(connection, 2)
    opcode = first & 0x0F
    length = second & 0x7F
    if length == 126:
        length = struct.unpack("!H", receive_exact(connection, 2))[0]
    elif length == 127:
        length = struct.unpack("!Q", receive_exact(connection, 8))[0]
    mask = receive_exact(connection, 4) if second & 0x80 else None
    payload = receive_exact(connection, length)
    if mask:
        payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    return opcode, payload


def http_json(port: int, cookie: str, host: str, path: str) -> dict[str, Any]:
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        connection.request(
            "GET",
            path,
            headers={"Host": host, "Cookie": cookie},
        )
        response = connection.getresponse()
        payload = response.read()
        if response.status != 200:
            raise RuntimeError(f"{path} returned HTTP {response.status}")
        return json.loads(payload)
    finally:
        connection.close()


def verify_session(
    port: int, cookie: str, host: str, space_id: str, account_id: str
) -> None:
    config = http_json(port, cookie, host, "/api/host/config")
    account = http_json(port, cookie, host, "/api/host/me")
    if config.get("default_space_id") != space_id:
        raise RuntimeError("the default Space id changed")
    if account.get("id") != account_id:
        raise RuntimeError("the Host Session no longer names the same Account")


def open_websocket(
    port: int, cookie: str, host: str, protocol_version: int
) -> tuple[socket.socket, int]:
    connection = socket.create_connection(("127.0.0.1", port), timeout=5)
    try:
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        request = (
            "GET /api/socket HTTP/1.1\r\n"
            f"Host: {host}\r\n"
            f"Cookie: {cookie}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        connection.sendall(request.encode("ascii"))
        response = bytearray()
        while not response.endswith(b"\r\n\r\n"):
            byte = receive_exact(connection, 1)
            response.extend(byte)
            if len(response) > 16 * 1024:
                raise RuntimeError("the WebSocket upgrade headers are too large")
        if not response.startswith(b"HTTP/1.1 101"):
            raise RuntimeError("the Gateway did not upgrade the root WebSocket")
        hello = json.dumps(
            {
                "type": "hello",
                "version": protocol_version,
                "capabilities": [],
                "release": "cluster-single-chaos",
            }
        ).encode("utf-8")
        send_frame(connection, 0x1, hello)
        while True:
            opcode, payload = receive_frame(connection)
            if opcode == 0x8:
                raise ConnectionError("the WebSocket closed before Hello")
            if opcode == 0x9:
                send_frame(connection, 0xA, payload)
                continue
            if opcode != 0x1:
                continue
            frame = json.loads(payload)
            if frame.get("type") == "hello":
                return connection, int(frame["version"])
    except BaseException:
        connection.close()
        raise


def write_evidence(path: Path, evidence: dict[str, Any]) -> None:
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(evidence, indent=2) + "\n", encoding="utf-8")
    temporary.replace(path)


def main() -> int:
    args = arguments()
    cookie = os.environ["NEHA_CHAOS_COOKIE"]
    evidence: dict[str, Any] = {
        "connections": 0,
        "reconnects": 0,
        "default_space_id": args.space_id,
        "account_id": args.account_id,
        "root_host": args.host,
        "protocol_version": None,
        "completed": False,
    }
    deadline = time.monotonic() + args.timeout
    try:
        while time.monotonic() < deadline:
            try:
                verify_session(
                    args.port, cookie, args.host, args.space_id, args.account_id
                )
                break
            except (OSError, RuntimeError, ValueError) as error:
                evidence["last_error"] = str(error)
                write_evidence(args.evidence, evidence)
                time.sleep(0.2)
        else:
            raise TimeoutError("the Host Session did not become reachable")
        while time.monotonic() < deadline:
            try:
                connection, version = open_websocket(
                    args.port, cookie, args.host, args.protocol_version
                )
            except (ConnectionError, OSError, TimeoutError, RuntimeError, ValueError) as error:
                evidence["last_error"] = str(error)
                write_evidence(args.evidence, evidence)
                time.sleep(0.2)
                continue
            evidence["connections"] += 1
            evidence["reconnects"] = max(0, evidence["connections"] - 1)
            evidence["protocol_version"] = version
            evidence.pop("last_error", None)
            verify_session(args.port, cookie, args.host, args.space_id, args.account_id)
            write_evidence(args.evidence, evidence)
            try:
                while time.monotonic() < deadline:
                    if args.stop_file.exists() and evidence["reconnects"] >= 1:
                        verify_session(
                            args.port, cookie, args.host, args.space_id, args.account_id
                        )
                        evidence["completed"] = True
                        write_evidence(args.evidence, evidence)
                        return 0
                    try:
                        opcode, payload = receive_frame(connection)
                    except socket.timeout:
                        continue
                    if opcode == 0x8:
                        break
                    if opcode == 0x9:
                        send_frame(connection, 0xA, payload)
            except (ConnectionError, OSError):
                pass
            finally:
                connection.close()
            if args.stop_file.exists() and evidence["reconnects"] >= 1:
                evidence["completed"] = True
                write_evidence(args.evidence, evidence)
                return 0
        raise TimeoutError("the root WebSocket did not reconnect before the deadline")
    except BaseException as error:
        evidence["error"] = str(error)
        write_evidence(args.evidence, evidence)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
