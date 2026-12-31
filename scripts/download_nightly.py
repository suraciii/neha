#!/usr/bin/env python3
"""Download non-release Nightly or workflow run artifacts via GitHub CLI (`gh`).

GitHub Actions Artifacts require an authenticated GitHub session even on public
repositories. This helper gives humans and Agents a single repeatable command
to fetch, extract, and SHA-256-verify Nightly packages for any platform.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Any, Callable


PLATFORM_ARTIFACTS: dict[str, str] = {
    "windows": "neha-windows-installer",
    "macos": "neha-macos-arm64-dmg",
    "android": "neha-android-apk",
    "linux": "neha-linux-x86_64",
}


def resolve_artifact_names(platform: str) -> list[str]:
    key = platform.strip().lower()
    if key == "all":
        return list(PLATFORM_ARTIFACTS.values())
    if key not in PLATFORM_ARTIFACTS:
        valid = ", ".join((*PLATFORM_ARTIFACTS, "all"))
        raise ValueError(f"unknown platform {platform!r}; expected one of: {valid}")
    return [PLATFORM_ARTIFACTS[key]]


def _run(cmd: list[str]) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        raise RuntimeError(
            f"command failed ({result.returncode}): {' '.join(cmd)}\n"
            f"stderr: {result.stderr.strip()}"
        )
    return result


def resolve_latest_nightly_run(
    *,
    repo: str,
    branch: str,
    runner: Callable[[list[str]], subprocess.CompletedProcess[str]] = _run,
) -> dict[str, Any]:
    raw = runner(
        [
            "gh",
            "run",
            "list",
            "--repo",
            repo,
            "--workflow",
            "nightly.yml",
            "--branch",
            branch,
            "--status",
            "success",
            "--limit",
            "1",
            "--json",
            "databaseId,headSha,createdAt,url",
        ]
    ).stdout
    runs = json.loads(raw)
    if not runs:
        raise RuntimeError(
            f"no completed successful nightly.yml run found on {repo}@{branch}; pass --run-id explicitly"
        )
    return runs[0]


def verify_sidecar_checksums(root: Path) -> list[str]:
    """Verify every `*.sha256` file under `root` against its sibling payload."""
    verified: list[str] = []
    for sidecar in sorted(root.rglob("*.sha256")):
        lines = [line.strip() for line in sidecar.read_text(encoding="utf-8").splitlines() if line.strip()]
        if len(lines) != 1:
            raise ValueError(f"{sidecar}: expected 1 checksum line, got {len(lines)}")
        parts = lines[0].split()
        if len(parts) < 2:
            raise ValueError(f"{sidecar}: malformed checksum line {lines[0]!r}")
        expected = parts[0].lower()
        if not re.fullmatch(r"[0-9a-f]{64}", expected):
            raise ValueError(f"{sidecar}: invalid sha256 digest {expected!r}")
        target_name = Path(parts[-1].lstrip("*")).name
        target = sidecar.parent / target_name
        if not target.is_file():
            raise ValueError(f"{sidecar}: target file {target_name} is missing")
        digest = hashlib.sha256(target.read_bytes()).hexdigest()
        if digest != expected:
            raise ValueError(f"{target}: sha256 mismatch ({digest} != {expected})")
        verified.append(str(target))
    return verified


def download_artifacts(
    *,
    repo: str,
    platform: str,
    out_dir: Path,
    run_id: str | None = None,
    branch: str = "main",
    runner: Callable[[list[str]], subprocess.CompletedProcess[str]] = _run,
) -> dict[str, Any]:
    artifacts = resolve_artifact_names(platform)
    meta: dict[str, Any] = {}
    if run_id is None:
        meta = resolve_latest_nightly_run(repo=repo, branch=branch, runner=runner)
        resolved_run_id = str(meta["databaseId"])
    else:
        resolved_run_id = str(run_id).strip()
        if not resolved_run_id.isdigit():
            raise ValueError(f"invalid run id {run_id!r}; expected numeric GitHub Actions run ID")

    out_dir.mkdir(parents=True, exist_ok=True)
    cmd = ["gh", "run", "download", resolved_run_id, "--repo", repo, "--dir", str(out_dir)]
    for name in artifacts:
        cmd.extend(["--name", name])
    runner(cmd)

    verified = verify_sidecar_checksums(out_dir)
    files = sorted(str(path) for path in out_dir.rglob("*") if path.is_file())
    return {
        "repo": repo,
        "run_id": resolved_run_id,
        "head_sha": meta.get("headSha"),
        "url": meta.get("url"),
        "artifacts": artifacts,
        "out_dir": str(out_dir),
        "files": files,
        "verified_sha256": verified,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Download non-release Nightly/CI installers and binaries from GitHub Actions Artifacts"
    )
    parser.add_argument(
        "--platform",
        default="linux",
        choices=[*PLATFORM_ARTIFACTS, "all"],
        help="Platform artifact group to download (default: linux)",
    )
    parser.add_argument("--run-id", help="Explicit GitHub Actions run ID (default: latest green nightly.yml)")
    parser.add_argument("--branch", default="main", help="Branch for latest nightly lookup (default: main)")
    parser.add_argument("--repo", default="suraciii/neha", help="GitHub repository (default: suraciii/neha)")
    parser.add_argument(
        "--out",
        type=Path,
        default=Path("/tmp/neha-nightly"),
        help="Destination directory outside the repository (default: /tmp/neha-nightly)",
    )
    parser.add_argument("--json", action="store_true", help="Print machine-readable JSON output")

    args = parser.parse_args(argv)
    result = download_artifacts(
        repo=args.repo,
        platform=args.platform,
        out_dir=args.out,
        run_id=args.run_id,
        branch=args.branch,
    )
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(f"Downloaded run {result['run_id']} ({', '.join(result['artifacts'])}) -> {result['out_dir']}")
        for path in result["files"]:
            print(f"  {path}")
        if result["verified_sha256"]:
            print(f"Verified SHA-256 for {len(result['verified_sha256'])} archive(s).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
