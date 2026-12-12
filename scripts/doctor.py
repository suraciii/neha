#!/usr/bin/env python3
"""Check local toolchain readiness for building, installing, and verifying Neha."""

from __future__ import annotations

import argparse
import json
import platform
import re
import shutil
import subprocess
import sys
from dataclasses import asdict, dataclass
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:  # Python < 3.11: fall back to regex parsing so doctor still runs.
    tomllib = None  # type: ignore[assignment]

ROOT = Path(__file__).resolve().parent.parent

VERSION_RE = re.compile(r"(\d+)\.(\d+)(?:\.(\d+))?")
RUST_VERSION_RE = re.compile(r'^\s*rust-version\s*=\s*"([^"]+)"', re.MULTILINE)
CHANNEL_RE = re.compile(r'^\s*channel\s*=\s*"([^"]+)"', re.MULTILINE)


@dataclass(frozen=True)
class CheckResult:
    name: str
    group: str
    status: str  # "ok" | "missing" | "outdated" | "timeout" | "skipped"
    found: str | None
    required: str | None
    hint: str | None


def parse_version(text: str) -> tuple[int, int, int] | None:
    match = VERSION_RE.search(text)
    if not match:
        return None
    major = int(match.group(1))
    minor = int(match.group(2))
    patch = int(match.group(3) or 0)
    return (major, minor, patch)


def format_version(version: tuple[int, int, int]) -> str:
    return f"{version[0]}.{version[1]}.{version[2]}"


def read_rust_requirements(root: Path) -> tuple[tuple[int, int, int], str | None]:
    msrv = (1, 94, 0)
    cargo_toml = root / "Cargo.toml"
    if cargo_toml.is_file():
        text = cargo_toml.read_text(encoding="utf-8")
        raw = None
        if tomllib is not None:
            raw = tomllib.loads(text).get("workspace", {}).get("package", {}).get("rust-version")
        else:
            match = RUST_VERSION_RE.search(text)
            raw = match.group(1) if match else None
        if isinstance(raw, str):
            parsed = parse_version(raw)
            if parsed is not None:
                msrv = parsed

    channel = None
    toolchain_toml = root / "rust-toolchain.toml"
    if toolchain_toml.is_file():
        text = toolchain_toml.read_text(encoding="utf-8")
        raw = None
        if tomllib is not None:
            raw = tomllib.loads(text).get("toolchain", {}).get("channel")
        else:
            match = CHANNEL_RE.search(text)
            raw = match.group(1) if match else None
        if isinstance(raw, str):
            channel = raw
    return msrv, channel


def probe_command(command: list[str], cwd: Path | None = None) -> tuple[str, str | None]:
    try:
        completed = subprocess.run(
            command,
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return ("timeout", None)
    except OSError:
        return ("missing", None)
    if completed.returncode != 0:
        return ("missing", None)
    output = (completed.stdout or completed.stderr).strip()
    return ("ok", output.splitlines()[0].strip() if output else "")


def check_versioned(
    name: str,
    group: str,
    binaries: tuple[str, ...],
    args: list[str],
    min_version: tuple[int, int, int],
    hint: str,
    *,
    cwd: Path | None = None,
    required_label: str | None = None,
) -> CheckResult:
    required = required_label or f">={min_version[0]}.{min_version[1]}"
    resolved = next((path for binary in binaries if (path := shutil.which(binary)) is not None), None)
    if resolved is None:
        return CheckResult(name, group, "missing", None, required, hint)
    state, raw = probe_command([resolved, *args], cwd=cwd)
    if state == "timeout":
        return CheckResult(
            name,
            group,
            "timeout",
            None,
            required,
            f"Timed out probing {name}; if rustup is installing a toolchain, retry after it finishes",
        )
    if state != "ok" or raw is None:
        return CheckResult(name, group, "missing", None, required, hint)
    parsed = parse_version(raw)
    if parsed is None:
        return CheckResult(name, group, "ok", raw, required, None)
    if parsed < min_version:
        return CheckResult(name, group, "outdated", format_version(parsed), required, hint)
    return CheckResult(name, group, "ok", format_version(parsed), required, None)


def check_any_binary(
    name: str,
    group: str,
    binaries: tuple[str, ...],
    hint: str,
) -> CheckResult:
    for binary in binaries:
        if shutil.which(binary) is not None:
            return CheckResult(name, group, "ok", binary, None, None)
    return CheckResult(name, group, "missing", None, None, hint)


def run_checks(root: Path, system: str | None = None) -> list[CheckResult]:
    current_os = system or platform.system()
    msrv, channel = read_rust_requirements(root)
    rust_label = f">={msrv[0]}.{msrv[1]}" + (f" (pinned {channel})" if channel else "")

    results: list[CheckResult] = [
        check_versioned(
            "rustc",
            "build",
            ("rustc",),
            ["--version"],
            msrv,
            "Install Rust via https://rustup.rs (rust-toolchain.toml selects the pinned toolchain)",
            cwd=root,
            required_label=rust_label,
        ),
        check_any_binary(
            "cargo",
            "build",
            ("cargo",),
            "Install Rust via https://rustup.rs",
        ),
        check_any_binary(
            "c-compiler",
            "build",
            ("cc", "gcc", "clang", "cl"),
            "Install a C compiler (e.g. build-essential / gcc / Xcode Command Line Tools)",
        ),
        check_versioned(
            "node",
            "build",
            ("node",),
            ["--version"],
            (24, 0, 0),
            "Install Node 24 or newer",
            required_label=">=24",
        ),
        check_versioned(
            "pnpm",
            "build",
            ("pnpm",),
            ["--version"],
            (11, 0, 0),
            "Install pnpm 11 or newer (e.g. corepack enable && corepack prepare pnpm@11 --activate)",
            required_label=">=11",
        ),
        check_any_binary(
            "just",
            "ci",
            ("just",),
            "Install just (e.g. cargo install just --locked, brew install just, or system package)",
        ),
        check_versioned(
            "python3",
            "ci",
            ("python3", "python"),
            ["--version"],
            (3, 11, 0),
            "Install Python 3.11 or newer",
            required_label=">=3.11",
        ),
        check_versioned(
            "cargo-nextest",
            "ci",
            ("cargo",),
            ["nextest", "--version"],
            (0, 9, 0),
            "Install with: cargo install cargo-nextest --locked",
            required_label=">=0.9",
        ),
        check_versioned(
            "cargo-deny",
            "ci",
            ("cargo",),
            ["deny", "--version"],
            (0, 14, 0),
            "Install with: cargo install cargo-deny --locked",
            required_label=">=0.14",
        ),
        check_any_binary(
            "javac",
            "ci",
            ("javac",),
            "Install JDK 21 for Android shell checks (`just checks-android` / `just ci`)",
        ),
    ]

    if current_os == "Linux":
        results.append(
            check_any_binary(
                "bubblewrap",
                "ci",
                ("bwrap",),
                "Install bubblewrap (e.g. sudo apt install bubblewrap)",
            )
        )
    else:
        results.append(
            CheckResult(
                "bubblewrap",
                "ci",
                "skipped",
                None,
                "Linux only",
                None,
            )
        )

    results.extend(
        [
            check_any_binary(
                "cmake",
                "optional",
                ("cmake",),
                "Install cmake when building aws-lc-sys targets that require it",
            ),
            check_any_binary(
                "docker",
                "optional",
                ("docker",),
                "Install Docker for test-pg, test-s3, and Compose stacks",
            ),
            check_any_binary(
                "k8s-render",
                "optional",
                ("kubectl", "kustomize"),
                "Install kubectl or kustomize for rendered Cluster manifest audits",
            ),
        ]
    )
    return results


def summarize(results: list[CheckResult], *, strict: bool = False) -> dict[str, object]:
    build_ok = all(r.status in ("ok", "skipped") for r in results if r.group == "build")
    ci_ok = build_ok and all(r.status in ("ok", "skipped") for r in results if r.group == "ci")
    return {
        "ok": ci_ok if strict else build_ok,
        "build_ok": build_ok,
        "ci_ok": ci_ok,
        "platform": platform.platform(),
        "checks": [asdict(item) for item in results],
    }


def print_human(summary: dict[str, object], results: list[CheckResult]) -> None:
    titles = {
        "build": "Build and install (required for `just install`)",
        "ci": "Verification gate (required for `just ci`)",
        "optional": "Optional suites",
    }
    hints: list[tuple[str, str]] = []
    for group in ("build", "ci", "optional"):
        print(f"{titles[group]}:")
        for item in results:
            if item.group != group:
                continue
            detail = item.found or "-"
            req = f" (need {item.required})" if item.required else ""
            print(f"  [{item.status:8}] {item.name:15} {detail}{req}")
            if item.status in ("missing", "outdated", "timeout") and item.hint and group != "optional":
                hints.append((item.name, item.hint))
        print()

    if hints:
        print("How to fix:")
        for name, hint in hints:
            print(f"  - {name}: {hint}")
        print()

    build_state = "ready" if summary["build_ok"] else "missing build requirements"
    ci_state = "ready" if summary["ci_ok"] else "missing CI requirements"
    print(f"Summary: build/install is {build_state}; full CI gate is {ci_state}.")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root")
    parser.add_argument("--json", action="store_true", help="Emit structured JSON for automation")
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Fail when CI gate tools are missing, not only build/install tools",
    )
    args = parser.parse_args(argv)

    results = run_checks(args.root.resolve())
    summary = summarize(results, strict=args.strict)
    if args.json:
        print(json.dumps(summary, indent=2))
    else:
        print_human(summary, results)
    return 0 if summary["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
