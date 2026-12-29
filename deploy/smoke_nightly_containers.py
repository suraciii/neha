#!/usr/bin/env python3
"""Verify published Nightly container images and run behavioral smoke tests."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import subprocess
import sys
import tomllib
from typing import Any, Callable


IMAGES = (
    "neha-space",
    "neha-supervisor",
    "neha-worker",
    "neha-worker-bin",
    "neha-supervisor-k8s",
    "neha-relay",
)


def parse_workspace_version(cargo_toml: Path) -> str:
    manifest = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))
    version = manifest.get("workspace", {}).get("package", {}).get("version")
    if not isinstance(version, str) or not version.strip():
        raise ValueError(f"{cargo_toml}: missing [workspace.package].version")
    return version.strip()


def parse_platform(platform: str) -> tuple[str, str]:
    os_name, sep, arch = platform.partition("/")
    if not sep or not os_name or not arch or "/" in arch:
        raise ValueError(f"invalid platform {platform!r}; expected <os>/<arch>")
    return os_name, arch


def manifest_contains_platform(
    manifest: dict[str, Any],
    expected_platform: str,
    *,
    allow_single_manifest: bool = True,
) -> bool:
    """Return True if an OCI image index contains `expected_platform`.

    Returns False if `manifest` is an index lacking the platform. If `manifest`
    is a single-platform image manifest (no `manifests` list), returns True only
    when `allow_single_manifest` is True (meaning a single pulled platform will
    be verified by `docker inspect`). Multi-architecture checks must pass
    `allow_single_manifest=False` so a single-arch manifest cannot silently pass.
    """
    entries = manifest.get("manifests")
    if not isinstance(entries, list):
        return allow_single_manifest
    expected = parse_platform(expected_platform)
    platforms = {
        (
            (entry.get("platform") or {}).get("os"),
            (entry.get("platform") or {}).get("architecture"),
        )
        for entry in entries
        if isinstance(entry, dict)
    }
    return expected in platforms


def _run(cmd: list[str], *, check: bool = True) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if check and result.returncode != 0:
        raise RuntimeError(
            f"command failed ({result.returncode}): {' '.join(cmd)}\n"
            f"stdout: {result.stdout.strip()}\n"
            f"stderr: {result.stderr.strip()}"
        )
    return result


def verify_and_smoke(
    *,
    registry: str,
    tag: str,
    channel_tag: str | None,
    workspace_version: str,
    platform: str,
    required_platforms: tuple[str, ...] | None = None,
    runner: Callable[..., subprocess.CompletedProcess[str]] = _run,
) -> None:
    expected_os, expected_arch = parse_platform(platform)
    manifest_platforms = required_platforms or (platform,)
    for required_platform in manifest_platforms:
        parse_platform(required_platform)

    tags_to_inspect = [tag]
    if channel_tag:
        tags_to_inspect.insert(0, channel_tag)

    for image in IMAGES:
        for current_tag in tags_to_inspect:
            runner(["docker", "manifest", "inspect", f"{registry}/{image}:{current_tag}"])

        tagged_ref = f"{registry}/{image}:{tag}"
        inspect_raw = runner(
            [
                "docker",
                "buildx",
                "imagetools",
                "inspect",
                tagged_ref,
                "--format",
                "{{json .Manifest}}",
            ]
        ).stdout
        manifest = json.loads(inspect_raw)
        allow_single_manifest = manifest_platforms == (platform,)
        for required_platform in manifest_platforms:
            if not manifest_contains_platform(
                manifest,
                required_platform,
                allow_single_manifest=allow_single_manifest,
            ):
                raise RuntimeError(f"{tagged_ref}: manifest index lacks {required_platform}")

        runner(["docker", "pull", tagged_ref])
        try:
            actual_platform = runner(
                [
                    "docker",
                    "inspect",
                    "--format",
                    "{{.Os}}/{{.Architecture}}",
                    tagged_ref,
                ]
            ).stdout.strip()
            if actual_platform != f"{expected_os}/{expected_arch}":
                raise RuntimeError(
                    f"{tagged_ref}: expected {expected_os}/{expected_arch}, got {actual_platform!r}"
                )

            if image == "neha-space":
                got = runner(
                    ["docker", "run", "--rm", "--entrypoint", "neha", tagged_ref, "--version"]
                ).stdout.strip()
                if got != f"neha {workspace_version}":
                    raise RuntimeError(
                        f"{tagged_ref}: got {got!r}, expected 'neha {workspace_version}'"
                    )
                runner(
                    [
                        "docker",
                        "run",
                        "--rm",
                        "--entrypoint",
                        "test",
                        tagged_ref,
                        "-f",
                        "/app/ui/index.html",
                    ]
                )
            elif image == "neha-supervisor":
                got = runner(
                    [
                        "docker",
                        "run",
                        "--rm",
                        "--entrypoint",
                        "neha-supervisor-docker",
                        tagged_ref,
                        "--version",
                    ]
                ).stdout.strip()
                if got != f"neha-supervisor-docker {workspace_version}":
                    raise RuntimeError(
                        f"{tagged_ref}: got {got!r}, expected 'neha-supervisor-docker {workspace_version}'"
                    )
            elif image in ("neha-worker", "neha-worker-bin"):
                if image == "neha-worker":
                    egress_label = runner(
                        [
                            "docker",
                            "inspect",
                            "--format",
                            '{{index .Config.Labels "org.neha.egress-guard"}}',
                            tagged_ref,
                        ]
                    ).stdout.strip()
                    if egress_label != "1":
                        raise RuntimeError(f"{tagged_ref}: missing org.neha.egress-guard=1 label")
                else:
                    for tool in ("/bin/nft", "/bin/tini"):
                        runner(["docker", "run", "--rm", "--entrypoint", tool, tagged_ref, "--version"])
                for entrypoint in ("neha-worker", "neha"):
                    got = runner(
                        [
                            "docker",
                            "run",
                            "--rm",
                            "--entrypoint",
                            entrypoint,
                            tagged_ref,
                            "--version",
                        ]
                    ).stdout.strip()
                    if got != f"neha-worker {workspace_version}":
                        raise RuntimeError(
                            f"{tagged_ref} ({entrypoint}): got {got!r}, expected 'neha-worker {workspace_version}'"
                        )
            elif image == "neha-supervisor-k8s":
                result = runner(["docker", "run", "--rm", tagged_ref], check=False)
                if result.returncode != 2 or "neha-supervisor-k8s:" not in result.stderr:
                    raise RuntimeError(
                        f"{tagged_ref}: expected exit 2 with neha-supervisor-k8s usage, "
                        f"got exit {result.returncode} and stderr {result.stderr!r}"
                    )
            elif image == "neha-relay":
                got = runner(
                    [
                        "docker",
                        "run",
                        "--rm",
                        "--entrypoint",
                        "neha-relay",
                        tagged_ref,
                        "--version",
                    ]
                ).stdout.strip()
                if got != f"neha-relay {workspace_version}":
                    raise RuntimeError(
                        f"{tagged_ref}: got {got!r}, expected 'neha-relay {workspace_version}'"
                    )
            print(f"verified {tagged_ref} ({platform})")
        finally:
            runner(["docker", "image", "rm", "-f", tagged_ref], check=False)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--registry", default="ghcr.io/suraciii")
    parser.add_argument("--tag", required=True)
    parser.add_argument(
        "--channel-tag",
        default="nightly",
        help="Optional channel tag to inspect alongside --tag; pass empty string to skip",
    )
    parser.add_argument("--platform", default="linux/amd64")
    parser.add_argument(
        "--require-platform",
        action="append",
        dest="required_platforms",
        help="Platform that must appear in the OCI manifest index (repeatable; defaults to --platform)",
    )
    parser.add_argument("--cargo-toml", type=Path, default=Path("Cargo.toml"))
    args = parser.parse_args(argv)

    workspace_version = parse_workspace_version(args.cargo_toml)
    verify_and_smoke(
        registry=args.registry,
        tag=args.tag,
        channel_tag=args.channel_tag or None,
        workspace_version=workspace_version,
        platform=args.platform,
        required_platforms=tuple(args.required_platforms) if args.required_platforms else None,
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
