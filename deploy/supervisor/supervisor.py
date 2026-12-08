#!/usr/bin/env python3
"""Neha worker Supervisor.

The Space asks this process to create, start, and stop one worker container per
Hosted Computer. It owns the Docker API; the Space container never does. The
API is internal, token protected, and has no public port.
"""

from __future__ import annotations

import errno
import hmac
import http.client
import json
import os
import re
import socket
import sys
import threading
import urllib.parse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path, PurePosixPath
from typing import Any

DOCKER_SOCKET = "/var/run/docker.sock"
# A host bind mount has worked since API version 1.43. Named volumes reach a
# Worker through `VolumeOptions.Subpath`, which Docker added in API version
# 1.45 (Engine 26.0); volume mode selects that version, probes `/version` at
# startup, and refuses an older daemon.
API_VERSION = "v1.43"
VOLUME_API_VERSION = "v1.45"
MINIMUM_API_VERSION = (1, 45)
TOKEN = os.environ.get("NEHA_SUPERVISOR_TOKEN", "")
WORKER_IMAGE = os.environ.get("NEHA_WORKER_IMAGE", "neha-worker:dev")
INTERNAL_NETWORK = os.environ.get("NEHA_WORKER_INTERNAL_NETWORK", "neha-internal")
PUBLIC_NETWORK = os.environ.get("NEHA_WORKER_PUBLIC_NETWORK", "neha-workers")
SPACE_URL = os.environ.get("NEHA_SPACE_URL", "http://localhost")
PUBLIC_HOST = os.environ.get("NEHA_PUBLIC_HOST", "")
# The host path is joined lexically: the Supervisor runs in its own container,
# where the host directory does not exist, so resolving it would be wrong. The
# Docker daemon interprets the resulting absolute path on the host. It is
# empty when no host bind mount is configured, which is valid in volume mode.
HOST_DATA_DIR = PurePosixPath(os.environ.get("NEHA_HOST_DATA_DIR", ""))
CONTAINER_WORKSPACES_DIR = Path(
    os.environ.get("NEHA_CONTAINER_WORKSPACES_DIR", "/workspaces")
).resolve()
CONTAINER_SPACES_DIR = Path(
    os.environ.get("NEHA_CONTAINER_SPACES_DIR", "/spaces")
).resolve()
# When set, a Workspace is mounted from a Docker named volume through
# `Subpath` instead of a host bind mount. The two trees are configured
# separately because a Supervisor may serve only one of them.
WORKSPACES_VOLUME = os.environ.get("NEHA_WORKSPACES_VOLUME", "").strip()
SPACES_VOLUME = os.environ.get("NEHA_SPACES_VOLUME", "").strip()
VOLUME_NAME = re.compile(r"^[a-zA-Z0-9][a-zA-Z0-9_.-]*$")
WORKER_EGRESS = os.environ.get("NEHA_WORKER_EGRESS", "auto")
# A Hosted Computer's Worker runs a desktop: Xvnc, openbox, and one Chromium
# with its renderers. Chromium alone holds about a hundred threads, and cgroup
# `pids` counts threads, so the defaults below are sized for the desktop rather
# than for a bare container. Rakazo's computer container states the same
# baseline (2 vCPU, 2 GB, 2048 PIDs); `docs/computer.md` records the choice.
WORKER_CPUS = os.environ.get("NEHA_WORKER_CPUS", "2.0")
WORKER_MEMORY = os.environ.get("NEHA_WORKER_MEMORY", "2g")
WORKER_PIDS = int(os.environ.get("NEHA_WORKER_PIDS", "2048"))
# Chromium's shared memory defaults to /dev/shm, which Docker caps at 64 MiB.
# The browser starts with `--disable-dev-shm-usage` so an older Worker without
# this mount still runs; a Worker created by this Supervisor gets a real one.
WORKER_SHM_SIZE = os.environ.get("NEHA_WORKER_SHM_SIZE", "256m")
WORKER_UID = 10001
WORKER_GID = 10001
BIND = os.environ.get("NEHA_SUPERVISOR_BIND", "0.0.0.0")
PORT = int(os.environ.get("NEHA_SUPERVISOR_PORT", "8787"))
UUID = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
RESET_STATES: dict[tuple[str | None, str], str] = {}
RESET_GENERATIONS: dict[tuple[str | None, str], int] = {}
RESET_STATE_LOCK = threading.Lock()
COMPUTER_LOCKS: dict[tuple[str | None, str], Any] = {}
COMPUTER_LOCKS_GUARD = threading.Lock()
SPACE_LOCKS: dict[str, Any] = {}
SPACE_LOCKS_GUARD = threading.Lock()
DIRECTORY_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW


class SpaceGate:
    def __init__(self) -> None:
        self.condition = threading.Condition()
        self.readers = 0
        self.writer = False

    @contextmanager
    def shared(self):
        with self.condition:
            if self.writer:
                raise ConflictError("a Space lifecycle cleanup is in progress")
            self.readers += 1
        try:
            yield
        finally:
            with self.condition:
                self.readers -= 1
                if not self.readers:
                    self.condition.notify_all()

    @contextmanager
    def exclusive(self):
        with self.condition:
            if self.writer or self.readers:
                raise ConflictError("another Space lifecycle operation is in progress")
            self.writer = True
        try:
            yield
        finally:
            with self.condition:
                self.writer = False
                self.condition.notify_all()


@contextmanager
def space_operation(space_id: str | None, exclusive: bool = False):
    if space_id is None:
        yield
        return
    with SPACE_LOCKS_GUARD:
        gate = SPACE_LOCKS.setdefault(space_id, SpaceGate())
    operation = gate.exclusive() if exclusive else gate.shared()
    with operation:
        yield


@contextmanager
def computer_operation(computer: str, space_id: str | None = None):
    with space_operation(space_id):
        key = (space_id, computer)
        with COMPUTER_LOCKS_GUARD:
            lock = COMPUTER_LOCKS.setdefault(key, threading.RLock())
        if not lock.acquire(blocking=False):
            raise ConflictError("another Worker lifecycle operation is in progress")
        try:
            yield
        finally:
            lock.release()


class DockerError(RuntimeError):
    pass


class ConflictError(RuntimeError):
    pass


class WorkspaceMissing(ValueError):
    pass


class UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self) -> None:
        super().__init__("localhost")
        self.sock_path = DOCKER_SOCKET

    def connect(self) -> None:
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(30)
        self.sock.connect(self.sock_path)


def _docker(
    method: str,
    path: str,
    payload: dict[str, Any] | None = None,
    *,
    versioned: bool = True,
) -> Any:
    version = api_version() if versioned else None
    body = None if payload is None else json.dumps(payload).encode()
    connection = UnixHTTPConnection()
    try:
        connection.request(
            method,
            f"/{version}{path}" if version else path,
            body=body,
            headers={"Content-Type": "application/json"} if body else {},
        )
        response = connection.getresponse()
        raw = response.read()
        if response.status >= 400:
            detail = raw.decode(errors="replace") if raw else ""
            raise DockerError(f"Docker {method} {path}: HTTP {response.status} {detail}")
        if not raw:
            return None
        try:
            return json.loads(raw)
        except json.JSONDecodeError:
            return raw.decode(errors="replace")
    finally:
        connection.close()


def api_version() -> str:
    """The Docker API version for the configured Workspace mount mode.

    Bind mounts keep the compatibility baseline; only a named-volume mount
    needs `VolumeOptions.Subpath`, so only that mode requires API 1.45 and the
    startup probe.
    """
    return VOLUME_API_VERSION if (WORKSPACES_VOLUME or SPACES_VOLUME) else API_VERSION


def docker(method: str, path: str, payload: dict[str, Any] | None = None) -> Any:
    return _docker(method, path, payload)


def docker_version() -> dict[str, Any]:
    """Reads the daemon version through Docker's unversioned `/version`."""
    version = _docker("GET", "/version", versioned=False)
    if not isinstance(version, dict):
        raise DockerError("Docker returned no version information")
    return version


def api_version_at_least(value: Any) -> bool:
    """Whether a Docker `ApiVersion` reaches the minimum this Supervisor needs."""
    if not isinstance(value, str):
        return False
    match = re.fullmatch(r"(\d+)\.(\d+)", value.strip())
    if match is None:
        return False
    return (int(match.group(1)), int(match.group(2))) >= MINIMUM_API_VERSION


def docker_ignoring_missing(
    method: str, path: str, payload: dict[str, Any] | None = None
) -> Any:
    try:
        return docker(method, path, payload)
    except DockerError as error:
        if "HTTP 404" in str(error):
            return None
        raise


def memory_bytes(value: str) -> int:
    units = {"k": 1024, "m": 1024**2, "g": 1024**3}
    text = value.strip().lower()
    if text and text[-1] in units:
        return int(float(text[:-1]) * units[text[-1]])
    return int(text)


def worker_resources() -> dict[str, int]:
    """The resources every Worker is meant to have.

    One map owns the numbers: `container_config` creates a Worker with them and
    `_ensure_worker` compares an existing container against them, so a changed
    default reaches an existing Computer without a second copy of the values.
    """
    return {
        "Memory": memory_bytes(WORKER_MEMORY),
        "NanoCpus": int(float(WORKER_CPUS) * 1_000_000_000),
        "PidsLimit": WORKER_PIDS,
        "ShmSize": memory_bytes(WORKER_SHM_SIZE),
    }


def worker_name(computer: str) -> str:
    return f"neha-worker-{computer}"


def workspace_location(
    workspace: str,
    space_id: str | None = None,
    expected_computer: str | None = None,
) -> tuple[Path, Path]:
    """Validates a Workspace name and returns its container-root candidate."""
    if not isinstance(workspace, str) or not workspace:
        raise ValueError("workspace is required")
    if space_id is not None:
        if not isinstance(space_id, str) or not UUID.fullmatch(space_id):
            raise ValueError("space is not an identifier")
        prefix = f"spaces/{space_id}/workspaces/"
        if not workspace.startswith(prefix):
            raise ValueError("workspace does not belong to the Space")
        computer = workspace[len(prefix):]
        if not UUID.fullmatch(computer):
            raise ValueError("workspace is not a Computer Workspace")
        if expected_computer is not None and computer != expected_computer:
            raise ValueError("workspace does not belong to the Computer")
        root = CONTAINER_SPACES_DIR
        parts = (space_id, "workspaces", computer)
    else:
        prefix = "workspaces/"
        if not workspace.startswith(prefix):
            raise ValueError("workspace is not a Computer Workspace")
        computer = workspace[len(prefix):]
        if not UUID.fullmatch(computer):
            raise ValueError("workspace is not a Computer Workspace")
        if expected_computer is not None and computer != expected_computer:
            raise ValueError("workspace does not belong to the Computer")
        root = CONTAINER_WORKSPACES_DIR
        parts = (computer,)
    root = root.resolve(strict=True)
    return root, root.joinpath(*parts)


def open_directory_at(parent_fd: int, name: str) -> int:
    try:
        return os.open(name, DIRECTORY_FLAGS, dir_fd=parent_fd)
    except OSError as error:
        if error.errno in (errno.ELOOP, errno.ENOTDIR):
            raise ValueError("workspace is not a real directory") from error
        raise


def open_directory_chain(
    root: Path, parts: tuple[str, ...], create: bool = False
) -> tuple[int, int, str]:
    """Opens every component relative to the previous fixed directory fd."""
    try:
        parent_fd = os.open(root, DIRECTORY_FLAGS)
    except OSError as error:
        if error.errno in (errno.ELOOP, errno.ENOTDIR):
            raise ValueError("workspace root is not a real directory") from error
        raise
    try:
        for index, part in enumerate(parts):
            created = False
            try:
                child_fd = open_directory_at(parent_fd, part)
            except FileNotFoundError:
                if not create:
                    raise WorkspaceMissing("the Computer Workspace does not exist yet")
                try:
                    os.mkdir(part, 0o755, dir_fd=parent_fd)
                    created = True
                except FileExistsError:
                    pass
                child_fd = open_directory_at(parent_fd, part)
            try:
                if created and hasattr(os, "geteuid") and os.geteuid() == 0:
                    os.fchown(child_fd, WORKER_UID, WORKER_GID)
            except Exception:
                os.close(child_fd)
                raise
            if index == len(parts) - 1:
                return parent_fd, child_fd, part
            os.close(parent_fd)
            parent_fd = child_fd
    except Exception:
        os.close(parent_fd)
        raise
    raise AssertionError("a directory chain has at least one component")


def open_workspace_fd(
    workspace: str,
    space_id: str | None = None,
    create: bool = False,
    expected_computer: str | None = None,
) -> tuple[int, int, str]:
    root, candidate = workspace_location(workspace, space_id, expected_computer)
    return open_directory_chain(root, candidate.relative_to(root).parts, create)


def workspace_container_path(
    workspace: str,
    space_id: str | None = None,
    create: bool = False,
    expected_computer: str | None = None,
) -> Path:
    """Returns a verified Workspace root inside the Supervisor's data mount."""
    _root, candidate = workspace_location(workspace, space_id, expected_computer)
    parent_fd, workspace_fd, _name = open_workspace_fd(
        workspace, space_id, create, expected_computer
    )
    os.close(workspace_fd)
    os.close(parent_fd)
    return candidate


def workspace_host_path(
    workspace: str,
    space_id: str | None = None,
    expected_computer: str | None = None,
) -> str:
    """Maps a verified container Workspace path onto the Docker host mount.

    The host path is joined lexically: the Supervisor container does not hold
    the host directory, and the Docker daemon interprets the result on the
    host. Every component was already verified inside the container with
    `O_DIRECTORY | O_NOFOLLOW`, so no host-side resolution is needed or safe.
    """
    path = workspace_container_path(workspace, space_id, False, expected_computer)
    if not HOST_DATA_DIR.is_absolute():
        raise ValueError(
            "NEHA_HOST_DATA_DIR is required for a bind-mounted Workspace; "
            "configure NEHA_WORKSPACES_VOLUME and NEHA_SPACES_VOLUME instead"
        )
    if space_id is not None:
        relative = path.relative_to(CONTAINER_SPACES_DIR.resolve(strict=True))
        host = PurePosixPath(HOST_DATA_DIR, "spaces", *relative.parts)
        if not host.is_relative_to(PurePosixPath(HOST_DATA_DIR, "spaces", space_id)):
            raise ValueError("workspace leaves the Space")
    else:
        host = PurePosixPath(HOST_DATA_DIR, "workspaces", path.name)
        if not host.is_relative_to(HOST_DATA_DIR):
            raise ValueError("workspace leaves the data directory")
    return str(host)


def workspace_volume_mount(
    workspace: str,
    space_id: str | None = None,
    expected_computer: str | None = None,
) -> dict[str, list[dict[str, Any]]]:
    """Builds the named-volume mount for a verified Computer Workspace.

    Only the Computer's own subpath is mounted at `/workspace`; the shared
    volume root is never a Worker mount, so one Computer cannot read another
    Computer's or another Space's files.
    """
    if space_id is not None:
        if not SPACES_VOLUME:
            raise ValueError("NEHA_SPACES_VOLUME is not configured for this Workspace")
        path = workspace_container_path(workspace, space_id, False, expected_computer)
        relative = path.relative_to(CONTAINER_SPACES_DIR.resolve(strict=True))
        source = SPACES_VOLUME
    else:
        if not WORKSPACES_VOLUME:
            raise ValueError(
                "NEHA_WORKSPACES_VOLUME is not configured for this Workspace"
            )
        path = workspace_container_path(workspace, space_id, False, expected_computer)
        relative = path.relative_to(CONTAINER_WORKSPACES_DIR.resolve(strict=True))
        source = WORKSPACES_VOLUME
    if not VOLUME_NAME.fullmatch(source):
        raise ValueError("a Workspace volume name is not a Docker volume name")
    computer = expected_computer or path.name
    subpath = volume_subpath(relative, space_id, computer)
    return {
        "Mounts": [
            {
                "Type": "volume",
                "Source": source,
                "Target": "/workspace",
                "VolumeOptions": {"Subpath": subpath},
            }
        ]
    }


def volume_subpath(
    relative: PurePosixPath,
    space_id: str | None,
    computer: str,
) -> str:
    """Validates the one subpath a named volume may mount for a Computer.

    The empty path (the volume root), any `.` or `..` segment, and any shape
    other than `<computer>` or `<space>/workspaces/<computer>` are refused, so
    a Worker can never receive the shared volume root.
    """
    parts = relative.parts
    if (
        not parts
        or any(part in ("", ".", "..") for part in parts)
        or parts[-1] != computer
        or (space_id is not None and parts != (space_id, "workspaces", computer))
        or (space_id is None and parts != (computer,))
    ):
        raise ValueError("workspace is not a mountable volume subpath")
    return "/".join(parts)


def workspace_mount(
    computer: str,
    workspace: str,
    space_id: str | None = None,
) -> dict[str, Any]:
    """Chooses the named-volume or host-bind mount for one Computer."""
    volume_configured = SPACES_VOLUME if space_id is not None else WORKSPACES_VOLUME
    if volume_configured:
        return workspace_volume_mount(workspace, space_id, computer)
    host_workspace = workspace_host_path(workspace, space_id, computer)
    if PurePosixPath(host_workspace).name != computer:
        raise ValueError("workspace does not belong to the Computer")
    return {"Binds": [f"{host_workspace}:/workspace:rw"]}


def workspace_for(computer: str, space_id: str | None = None) -> str:
    if space_id is not None:
        return f"spaces/{space_id}/workspaces/{computer}"
    return f"workspaces/{computer}"


def clear_directory_fd(directory_fd: int) -> None:
    with os.scandir(directory_fd) as entries:
        for entry in entries:
            if entry.is_dir(follow_symlinks=False):
                child_fd = open_directory_at(directory_fd, entry.name)
                try:
                    clear_directory_fd(child_fd)
                finally:
                    os.close(child_fd)
                os.rmdir(entry.name, dir_fd=directory_fd)
            else:
                os.unlink(entry.name, dir_fd=directory_fd)


def reset_workspace(computer: str, space_id: str | None = None) -> None:
    parent_fd, workspace_fd, _name = open_workspace_fd(
        workspace_for(computer, space_id), space_id, True, computer
    )
    try:
        clear_directory_fd(workspace_fd)
    finally:
        os.close(workspace_fd)
        os.close(parent_fd)


def remove_workspace(computer: str, space_id: str | None = None) -> None:
    try:
        parent_fd, workspace_fd, name = open_workspace_fd(
            workspace_for(computer, space_id), space_id, False, computer
        )
    except WorkspaceMissing:
        return
    try:
        try:
            clear_directory_fd(workspace_fd)
        finally:
            os.close(workspace_fd)
        os.rmdir(name, dir_fd=parent_fd)
    finally:
        os.close(parent_fd)


def remove_space_workspaces(space_id: str) -> None:
    if not isinstance(space_id, str) or not UUID.fullmatch(space_id):
        raise ValueError("space is not an identifier")
    try:
        parent_fd, workspaces_fd, name = open_directory_chain(
            CONTAINER_SPACES_DIR, (space_id, "workspaces")
        )
    except WorkspaceMissing:
        return
    try:
        try:
            clear_directory_fd(workspaces_fd)
        finally:
            os.close(workspaces_fd)
        os.rmdir(name, dir_fd=parent_fd)
    finally:
        os.close(parent_fd)


def reset_snapshot(computer: str, space_id: str | None = None) -> tuple[str, int]:
    with RESET_STATE_LOCK:
        key = (space_id, computer)
        return RESET_STATES.get(key, "none"), RESET_GENERATIONS.get(key, 0)


def begin_reset(computer: str, space_id: str | None = None) -> int:
    with RESET_STATE_LOCK:
        key = (space_id, computer)
        generation = RESET_GENERATIONS.get(key, 0) + 1
        RESET_GENERATIONS[key] = generation
        RESET_STATES[key] = "running"
        return generation


def finish_reset(
    computer: str, generation: int, state: str, space_id: str | None = None
) -> None:
    with RESET_STATE_LOCK:
        key = (space_id, computer)
        if RESET_GENERATIONS.get(key) == generation:
            RESET_STATES[key] = state


def forget_reset_state(computer: str, space_id: str | None = None) -> None:
    with RESET_STATE_LOCK:
        RESET_STATES.pop((space_id, computer), None)
        RESET_GENERATIONS.pop((space_id, computer), None)


def container_config(
    computer: str,
    workspace: str,
    token: str,
    space_id: str | None = None,
    public_host: str | None = None,
    image: str | None = None,
) -> dict[str, Any]:
    """Builds the create request for one worker.

    A worker has no public port, a read-only root, its own tmpfs, no Linux
    capabilities, and one mount: the Computer's Workspace root.
    """
    workspace_mount_config = workspace_mount(computer, workspace, space_id)
    if WORKER_EGRESS == "restricted":
        network = INTERNAL_NETWORK
    elif WORKER_EGRESS in ("auto", "open"):
        network = PUBLIC_NETWORK
    else:
        raise ValueError("NEHA_WORKER_EGRESS must be auto, restricted, or open")
    worker_host = PUBLIC_HOST
    if public_host is not None:
        if not isinstance(public_host, str) or not public_host:
            raise ValueError("public host is required")
        if "/" in public_host or " " in public_host:
            raise ValueError("public host is not a host")
        hostname, separator, port = public_host.partition(":")
        if separator and (not port.isdigit() or not 0 < int(port) < 65536):
            raise ValueError("public host port is not valid")
        hostname = hostname.lower()
        if not hostname:
            raise ValueError("public host is required")
        public_base = PUBLIC_HOST.split(":", 1)[0].lower()
        if space_id is not None:
            # A SingleOrigin deployment serves the Space on the bare public
            # base, which no single-label Space address rule can accept. A
            # subdomain deployment serves `<address>.<public_base>`.
            if not (public_base and hostname == public_base):
                if public_base:
                    suffix = f".{public_base}"
                    if not hostname.endswith(suffix):
                        raise ValueError("public host leaves the deployment domain")
                    address = hostname[: -len(suffix)]
                else:
                    address = hostname
                if not re.match(r"^[a-z0-9](?:[a-z0-9-]{1,46}[a-z0-9])?$", address):
                    raise ValueError("public host is not a Space address")
        worker_host = public_host
    environment = [
        f"NEHA_WORKER_SPACE_URL={SPACE_URL}",
        f"NEHA_WORKER_HOST={worker_host}",
        f"NEHA_WORKER_COMPUTER={computer}",
        f"NEHA_WORKER_TOKEN={token}",
        "NEHA_WORKER_WORKSPACE=/workspace",
    ]
    labels = {"neha.worker": "1", "neha.computer": computer}
    if space_id is not None:
        labels["neha.space_id"] = space_id
    if image is not None and (not isinstance(image, str) or not image.strip()):
        raise ValueError("worker image is required when provided")
    return {
        "Image": image.strip() if image is not None else WORKER_IMAGE,
        "Env": environment,
        "WorkingDir": "/workspace",
        "Labels": labels,
        "HostConfig": {
            **workspace_mount_config,
            "ReadonlyRootfs": True,
            "Tmpfs": {"/tmp": "rw,noexec,nosuid,size=256m"},
            "CapDrop": ["ALL"],
            "SecurityOpt": ["no-new-privileges"],
            "NetworkMode": network,
            **worker_resources(),
            "Init": True,
            "RestartPolicy": {"Name": "no"},
        },
    }


def find_worker_info(
    computer: str, space_id: str | None = None
) -> dict[str, Any] | None:
    name = worker_name(computer)
    try:
        info = docker("GET", f"/containers/{urllib.parse.quote(name, safe='')}/json")
    except DockerError as error:
        if "HTTP 404" in str(error):
            return None
        raise
    if not isinstance(info, dict):
        raise DockerError("Docker returned no container details")
    labels = info.get("Config", {}).get("Labels", {})
    if not isinstance(labels, dict):
        labels = {}
    if labels.get("neha.worker") != "1":
        raise ValueError("container is not a Neha worker")
    if labels.get("neha.computer") != computer:
        raise ValueError("worker container belongs to another Computer")
    if space_id is None:
        if "neha.space_id" in labels:
            raise ValueError("worker container belongs to a hosted Space")
    elif labels.get("neha.space_id") != space_id:
        raise ValueError("worker container belongs to another Space")
    return info


def find_worker(computer: str, space_id: str | None = None) -> str | None:
    info = find_worker_info(computer, space_id)
    return info.get("Id") if info else None


def _remove_container(container: str) -> None:
    """Removes one container and leaves its Workspace alone.

    `delete_worker` also clears the Workspace. Replacing a Worker because its
    image or resources changed must not, because the Bot's files live there.
    """
    docker(
        "DELETE",
        f"/containers/{urllib.parse.quote(container, safe='')}?force=1",
    )


def _worker_image_id(image: str) -> str | None:
    """Returns the image id a Worker would start, or None when it is unknown.

    A Supervisor may run before its Worker image exists (a fresh checkout, or a
    build still running). An unknown id keeps the existing container: replacing
    a working Worker on a failed lookup would stop a Bot for no reason.
    """
    try:
        info = docker("GET", f"/images/{urllib.parse.quote(image, safe='')}/json")
    except DockerError:
        return None
    return info.get("Id") if isinstance(info, dict) else None


def _worker_drift(info: dict[str, Any], image: str) -> bool:
    """Whether a container predates the image or resources it should have.

    A drift is only actionable once the image the Worker should start can be
    resolved. Replacing a container with an image Docker does not have would
    delete the only Worker the Computer has.
    """
    wanted = _worker_image_id(image)
    if wanted is None:
        return False
    current = info.get("Image")
    if not isinstance(current, str) or current != wanted:
        return True
    host = info.get("HostConfig")
    host = host if isinstance(host, dict) else {}
    return any(host.get(name) != value for name, value in worker_resources().items())


def _worker_running(info: dict[str, Any]) -> bool:
    """Whether the container is running, erring toward "running".

    A missing or malformed state is no evidence that a Worker is stopped, and
    a replacement removes the container: only an explicit `Running is False`
    allows it.
    """
    state = info.get("State")
    running = state.get("Running") if isinstance(state, dict) else None
    return running is not False


def ensure_worker(
    computer: str,
    workspace: str,
    token: str,
    space_id: str | None = None,
    public_host: str | None = None,
    image: str | None = None,
) -> str:
    with computer_operation(computer, space_id):
        return _ensure_worker(computer, workspace, token, space_id, public_host, image)


def _ensure_worker(
    computer: str,
    workspace: str,
    token: str,
    space_id: str | None,
    public_host: str | None,
    image: str | None,
) -> str:
    workspace_location(workspace, space_id, computer)
    existing_info = find_worker_info(computer, space_id)
    workspace_container_path(workspace, space_id, True, computer)
    wanted_image = (
        image.strip()
        if isinstance(image, str) and image.strip()
        else WORKER_IMAGE
    )
    if existing_info is not None:
        existing = existing_info.get("Id")
        if not _worker_drift(existing_info, wanted_image):
            return existing
        # A running Worker may be executing a Bot's action; it is replaced on
        # a later ensure, once the Supervisor has stopped it for idleness.
        if _worker_running(existing_info):
            return existing
        _remove_container(existing)
    name = worker_name(computer)
    path = f"/containers/create?name={urllib.parse.quote(name, safe='')}"
    created = docker(
        "POST",
        path,
        container_config(computer, workspace, token, space_id, public_host, image),
    )
    if not isinstance(created, dict) or not created.get("Id"):
        raise DockerError("Docker did not return a container id")
    return created["Id"]


def worker_id(computer: str, space_id: str | None = None) -> str:
    existing = find_worker(computer, space_id)
    if not existing:
        raise DockerError("no such worker")
    return existing


def action(computer: str, name: str, space_id: str | None = None) -> None:
    with computer_operation(computer, space_id):
        _action(computer, name, space_id)


def _action(computer: str, name: str, space_id: str | None = None) -> None:
    if name == "start":
        state, _ = reset_snapshot(computer, space_id)
        if state in ("running", "failed"):
            raise ConflictError("a reset is running or failed; retry the reset before start")
    container = worker_id(computer, space_id)
    docker("POST", f"/containers/{urllib.parse.quote(container, safe='')}/{name}")


def delete_worker(computer: str, space_id: str | None = None) -> bool:
    with computer_operation(computer, space_id):
        container = find_worker(computer, space_id)
        if container is not None:
            _remove_container(container)
        remove_workspace(computer, space_id)
        forget_reset_state(computer, space_id)
        return container is not None


def reset_worker(computer: str, space_id: str | None = None) -> int:
    with computer_operation(computer, space_id):
        info = find_worker_info(computer, space_id)
        if info is not None and info.get("State", {}).get("Running") is True:
            raise ConflictError("stop the Worker before reset")
        generation = begin_reset(computer, space_id)
        try:
            reset_workspace(computer, space_id)
        except Exception:
            finish_reset(computer, generation, "failed", space_id)
            raise
        finish_reset(computer, generation, "complete", space_id)
        return generation


def delete_space_workers(space_id: str, keep_data: bool = True) -> None:
    if not isinstance(space_id, str) or not UUID.fullmatch(space_id):
        raise ValueError("space is not an identifier")
    with space_operation(space_id, exclusive=True):
        filters = json.dumps(
            {"label": ["neha.worker=1", f"neha.space_id={space_id}"]}
        )
        query = urllib.parse.urlencode({"filters": filters, "all": "1"})
        containers = docker("GET", f"/containers/json?{query}")
        if not isinstance(containers, list):
            raise DockerError("Docker returned no container list")
        for container in containers:
            if (
                not isinstance(container, dict)
                or not isinstance(container.get("Id"), str)
                or not container["Id"]
            ):
                raise DockerError("Docker returned no container id")
            path = urllib.parse.quote(container["Id"], safe="")
            docker_ignoring_missing("POST", f"/containers/{path}/stop")
            docker_ignoring_missing("DELETE", f"/containers/{path}?force=1")
        if not keep_data:
            remove_space_workspaces(space_id)
            with RESET_STATE_LOCK:
                keys = {
                    key
                    for key in RESET_STATES.keys() | RESET_GENERATIONS.keys()
                    if key[0] == space_id
                }
                for key in keys:
                    RESET_STATES.pop(key, None)
                    RESET_GENERATIONS.pop(key, None)


class Handler(BaseHTTPRequestHandler):
    server_version = "neha-supervisor/0.1"

    def log_message(self, fmt: str, *args: Any) -> None:
        print(f"supervisor: {fmt % args}", file=sys.stderr)

    def authorized(self) -> bool:
        if not TOKEN:
            return False
        header = self.headers.get("Authorization", "")
        expected = f"Bearer {TOKEN}"
        return hmac.compare_digest(header, expected)

    def reply(self, status: int, payload: dict[str, Any] | None = None) -> None:
        body = b"" if payload is None else json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if body:
            self.wfile.write(body)

    def body(self) -> dict[str, Any]:
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length else b""
        try:
            value = json.loads(raw or b"{}")
        except json.JSONDecodeError as error:
            raise ValueError("the request body is not JSON") from error
        if not isinstance(value, dict):
            raise ValueError("the request body is not an object")
        return value

    def route(self) -> tuple[str, list[str]]:
        path = urllib.parse.urlparse(self.path).path
        return path, [part for part in path.split("/") if part]

    def query_space(self) -> str | None:
        query = urllib.parse.parse_qs(urllib.parse.urlparse(self.path).query)
        value = query.get("space_id", [None])[0]
        if value is not None and not UUID.fullmatch(value):
            raise ValueError("space is not an identifier")
        return value

    def do_GET(self) -> None:
        path, parts = self.route()
        if path == "/healthz":
            self.reply(200, {"ok": True})
            return
        if not self.authorized():
            self.reply(401)
            return
        try:
            if len(parts) == 4 and parts[:2] == ["v1", "workers"] and parts[3] == "reset":
                computer = parts[2]
                if not UUID.fullmatch(computer):
                    raise ValueError("computer is not an identifier")
                space_id = self.query_space()
                state, generation = reset_snapshot(computer, space_id)
                self.reply(200, {"state": state, "generation": generation})
                return
            self.reply(404)
        except ValueError as error:
            self.reply(400, {"error": str(error)})

    def do_POST(self) -> None:
        if not self.authorized():
            self.reply(401)
            return
        try:
            path, parts = self.route()
            if parts == ["v1", "workers"]:
                request = self.body()
                computer = request.get("computer")
                workspace = request.get("workspace")
                space_id = request.get("space_id")
                public_host = request.get("public_host")
                image = request.get("image")
                token = request.get("token")
                if not isinstance(computer, str) or not UUID.fullmatch(computer):
                    raise ValueError("computer is not an identifier")
                if not isinstance(workspace, str):
                    raise ValueError("workspace is required")
                if space_id is not None and (
                    not isinstance(space_id, str) or not UUID.fullmatch(space_id)
                ):
                    raise ValueError("space is not an identifier")
                if public_host is not None and not isinstance(public_host, str):
                    raise ValueError("public host is not a host")
                if image is not None and (not isinstance(image, str) or not image.strip()):
                    raise ValueError("worker image is required when provided")
                if not isinstance(token, str) or not token:
                    raise ValueError("token is required")
                container = ensure_worker(
                    computer, workspace, token, space_id, public_host, image
                )
                self.reply(201, {"container": container})
                return
            if len(parts) == 4 and parts[:2] == ["v1", "workers"]:
                computer, action_name = parts[2], parts[3]
                if not UUID.fullmatch(computer):
                    raise ValueError("computer is not an identifier")
                if action_name not in ("start", "stop", "reset"):
                    self.reply(404)
                    return
                space_id = self.query_space()
                if action_name == "reset":
                    generation = reset_worker(computer, space_id)
                    self.reply(202, {"generation": generation})
                    return
                else:
                    action(computer, action_name, space_id)
                self.reply(204)
                return
            self.reply(404)
        except DockerError as error:
            print(f"supervisor: {error}", file=sys.stderr)
            self.reply(502, {"error": str(error)})
        except ConflictError as error:
            self.reply(409, {"error": str(error)})
        except ValueError as error:
            self.reply(400, {"error": str(error)})
        except Exception as error:  # noqa: BLE001 - the process stays available
            print(f"supervisor: unexpected {error}", file=sys.stderr)
            self.reply(500, {"error": "internal Supervisor error"})

    def do_DELETE(self) -> None:
        if not self.authorized():
            self.reply(401)
            return
        try:
            path, parts = self.route()
            if len(parts) == 4 and parts[:2] == ["v1", "spaces"] and parts[3] == "workers":
                space_id = parts[2]
                if path != f"/v1/spaces/{space_id}/workers" or not UUID.fullmatch(space_id):
                    raise ValueError("space is not an identifier")
                query = urllib.parse.parse_qs(
                    urllib.parse.urlparse(self.path).query, keep_blank_values=True
                )
                if "keep_data" not in query:
                    # Older Space versions sent no query and only removed
                    # containers. Preserve their Workspace data on upgrade.
                    keep_data = True
                else:
                    values = query["keep_data"]
                    if len(values) != 1 or values[0] not in ("true", "false"):
                        raise ValueError("keep_data must be true or false")
                    keep_data = values[0] == "true"
                delete_space_workers(space_id, keep_data)
                self.reply(204)
                return
            if len(parts) == 3 and parts[:2] == ["v1", "workers"]:
                computer = parts[2]
                if not UUID.fullmatch(computer):
                    raise ValueError("computer is not an identifier")
                if not delete_worker(computer, self.query_space()):
                    self.reply(404)
                    return
                self.reply(204)
                return
            self.reply(404)
        except DockerError as error:
            self.reply(502, {"error": str(error)})
        except ConflictError as error:
            self.reply(409, {"error": str(error)})
        except ValueError as error:
            self.reply(400, {"error": str(error)})
        except Exception as error:  # noqa: BLE001 - the process stays available
            print(f"supervisor: unexpected {error}", file=sys.stderr)
            self.reply(500, {"error": "internal Supervisor error"})


def main() -> int:
    if not TOKEN:
        print("supervisor: NEHA_SUPERVISOR_TOKEN is required", file=sys.stderr)
        return 2
    volume_mode = bool(WORKSPACES_VOLUME or SPACES_VOLUME)
    if volume_mode:
        for name in (WORKSPACES_VOLUME, SPACES_VOLUME):
            if name and not VOLUME_NAME.fullmatch(name):
                print(
                    f"supervisor: {name!r} is not a Docker volume name",
                    file=sys.stderr,
                )
                return 2
        if WORKSPACES_VOLUME and WORKSPACES_VOLUME == SPACES_VOLUME:
            # Flat Computer roots and hosted Space roots would share one
            # namespace; keep each tree on its own volume.
            print(
                "supervisor: NEHA_WORKSPACES_VOLUME and NEHA_SPACES_VOLUME "
                "must be different volumes",
                file=sys.stderr,
            )
            return 2
        # Docker 26.0 added `VolumeOptions.Subpath`; an older daemon would
        # ignore the field and mount the whole shared volume. Refuse to start
        # rather than expose one Computer's files to another.
        try:
            version = docker_version()
        except (DockerError, OSError, http.client.HTTPException) as error:
            print(
                f"supervisor: the Docker API version could not be read: {error}",
                file=sys.stderr,
            )
            return 2
        api_version = version.get("ApiVersion")
        if not api_version_at_least(api_version):
            print(
                "supervisor: Docker API %s is older than 1.45; "
                "a named-volume Workspace mount needs 1.45 or newer"
                % (api_version or "unknown"),
                file=sys.stderr,
            )
            return 2
    elif not HOST_DATA_DIR.is_absolute():
        print(
            "supervisor: NEHA_HOST_DATA_DIR must be the absolute host path to "
            "the deployment data directory",
            file=sys.stderr,
        )
        return 2
    server = ThreadingHTTPServer((BIND, PORT), Handler)
    print(f"supervisor: listening on {BIND}:{PORT}", file=sys.stderr)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        return 0
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
