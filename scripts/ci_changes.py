#!/usr/bin/env python3
"""Classify changed paths into CI domains for conditional workflow execution.

Unknown paths, missing git history, and explicit full-run events fail closed
so every CI domain runs rather than silently skipping coverage.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path, PurePosixPath

DOMAINS = (
    "docs",
    "workflows",
    "e2e",
    "rust",
    "chaos",
    "ui",
    "desktop",
    "android",
    "deploy",
    "platform",
    "platform_runtime",
)

ZERO_SHA = "0" * 40

ROOT_DOCS = {
    "AGENTS.md",
    "CHANGELOG.md",
    "CHANGELOG.zh-CN.md",
    "CODE_OF_CONDUCT.md",
    "CODING_STANDARDS.md",
    "CONTEXT.md",
    "CONTRIBUTING.md",
    "LICENSE",
    "README.md",
    "README.en.md",
    "SECURITY.md",
    "llms.txt",
}

DOC_ROOTS = {"docs", "specs"}

FULL_CI_FILES = {
    ".gitattributes",
    ".gitignore",
    ".github/workflows/ci.yml",
    ".github/workflows/cross-platform.yml",
    "Justfile",
    "scripts/ci_changes.py",
    "scripts/test_ci_changes.py",
    "scripts/verify.py",
}

WORKFLOW_ONLY_FILES = {
    ".github/dependabot.yml",
    ".github/workflows/distribute-cdn.yml",
    ".github/workflows/nightly.yml",
    ".github/workflows/release-promote.yml",
    ".github/workflows/release.yml",
    ".github/workflows/stable-canary.yml",
    ".github/zizmor.yml",
}

# Workflow files whose contracts are asserted by deploy/tests/test_layout.py.
DEPLOY_WORKFLOW_FILES = {
    ".github/workflows/distribute-cdn.yml",
    ".github/workflows/nightly.yml",
    ".github/workflows/release-promote.yml",
    ".github/workflows/release.yml",
}

ANDROID_SCRIPTS = {
    "scripts/android_release.py",
    "scripts/check_android.py",
    "scripts/test_android_release.py",
}

# Android files directly read by Web UI contract/theme Vitest suites.
ANDROID_UI_CONTRACT_FILES = {
    "apps/android/android/app/src/main/java/ai/neha/android/MainActivity.java",
    "apps/android/android/app/src/main/java/ai/neha/android/VoiceCallSignal.java",
    "apps/android/www/styles.css",
}

DOCS_SCRIPTS = {
    "scripts/check_python_cache.py",
    "scripts/check_specs.py",
    "scripts/check_windows_paths.py",
    "scripts/ci_changed.py",
    "scripts/distribute_cdn.py",
    "scripts/doctor.py",
    "scripts/download_nightly.py",
    "scripts/install.py",
    "scripts/release_prep.py",
    "scripts/test_check_specs.py",
    "scripts/test_check_windows_paths.py",
    "scripts/test_distribute_cdn.py",
    "scripts/test_download_nightly.py",
    "scripts/test_doctest_scan.py",
    "scripts/test_local_dx.py",
    "scripts/test_release_prep.py",
    "scripts/test_verify_release_draft.py",
    "scripts/update_models_dev.py",
    "scripts/verify_release_draft.py",
}

ARCH_SCRIPTS = {
    "scripts/check_arch.py",
    "scripts/check_test_hygiene.py",
    "scripts/doctest_scan.py",
    "scripts/test_check_arch.py",
    "scripts/test_check_test_hygiene.py",
}

# Paths that change the `neha` binary or its platform runtime behaviour: the
# crates it is built from (including the domain library's Computer runtime
# seam), the build and toolchain configuration, and the headless probe itself.
# When selected, the macOS and Windows jobs run their workspace compile and
# platform tests, and only build the binary probe when `platform_runtime` is
# true. Pure service crates (neha-space, neha-host, neha-gateway, and the like)
# stay false; unknown paths and full runs fail closed to true.
PLATFORM_RUNTIME_CRATE_PREFIXES = (
    "crates/neha/",
    "crates/neha-computer/",
    "crates/neha-computer-daemon/",
    "crates/neha-sandbox/",
    "crates/neha-mcp/",
    "crates/neha-app/",
)

# Paths under crates/ that govern PostgreSQL multi-process failover,
# schema expand/contract rollout, hosting lifecycle, or the Cluster Gateway.
# Ordinary Rust edits still run Tests (including PostgreSQL) on pull requests
# and Cluster chaos on every main push and merge-queue group.
CHAOS_CRATE_PREFIXES = (
    "crates/neha-deployment/",
    "crates/neha-gateway/",
    "crates/neha-host/",
    "crates/neha-app/tests/chaos/",
    "crates/neha-record/",
    "crates/neha/src/record/",
    "crates/neha-record-sql/",
    "crates/neha-space/src/postgres/",
    "crates/neha-space/src/space_backend/",
    "crates/neha-sql/",
)

CHAOS_CRATE_FILES = {
    "crates/neha-app/src/cli/deployment.rs",
    "crates/neha-app/src/cli/migrate_db.rs",
    "crates/neha-app/src/cli/migrate_schema.rs",
    "crates/neha-space/src/deployment.rs",
    "crates/neha-space/src/migration.rs",
    "crates/neha-space/src/server/startup.rs",
    "crates/neha-space/src/space.rs",
    "crates/neha-space/src/space/workers.rs",
    "crates/neha-space/src/space/workers/archive.rs",
    "crates/neha-space/src/space_backend.rs",
    "crates/neha-space/src/workers.rs",
    "crates/neha-space/src/workers/archive.rs",
    "crates/neha-space/src/workers/reset.rs",
    "crates/neha/src/record.rs",
    "crates/neha/src/schema.rs",
}


def all_domains() -> dict[str, bool]:
    return {domain: True for domain in DOMAINS}


def empty_domains() -> dict[str, bool]:
    result = {domain: False for domain in DOMAINS}
    result["docs"] = True
    return result


def normalize(path: str) -> str:
    cleaned = path.strip().replace("\\", "/")
    while cleaned.startswith("./"):
        cleaned = cleaned[2:]
    return cleaned


def is_pure_doc(path: str, parts: tuple[str, ...]) -> bool:
    if path in ROOT_DOCS:
        return True
    if parts and parts[0] in DOC_ROOTS:
        return True
    if path == ".github/PULL_REQUEST_TEMPLATE.md" or path.startswith(".github/ISSUE_TEMPLATE/"):
        return True
    if path in {"eng/agent-desktop/README.md", "eng/dsh-cua/README.md"}:
        return True
    if len(parts) == 2 and parts[0] == "eng" and path.endswith(".md"):
        return True
    if len(parts) >= 3 and parts[0] == ".agents" and parts[1] == "skills" and path.endswith(".md"):
        return True
    return False


def classify_paths(paths: list[str]) -> dict[str, bool]:
    cleaned = [p for raw in paths if (p := normalize(raw))]
    if not cleaned:
        return all_domains()

    domains = empty_domains()
    for path in cleaned:
        parts = PurePosixPath(path).parts

        if path in FULL_CI_FILES:
            return all_domains()

        if is_pure_doc(path, parts):
            domains["docs"] = True
            continue

        if path in WORKFLOW_ONLY_FILES:
            domains["workflows"] = True
            if path in DEPLOY_WORKFLOW_FILES:
                domains["deploy"] = True
            continue

        if path.startswith(".github/workflows/"):
            return all_domains()

        if path == "Cargo.toml":
            domains["rust"] = True
            domains["platform"] = True
            domains["platform_runtime"] = True
            domains["desktop"] = True
            domains["android"] = True
            domains["deploy"] = True
            continue

        if path == "rust-toolchain.toml":
            domains["rust"] = True
            domains["chaos"] = True
            domains["platform"] = True
            domains["platform_runtime"] = True
            domains["deploy"] = True
            continue

        # Cargo.lock changes the binary's dependency graph; `.cargo/` carries
        # build and deployment settings (for example the macOS deployment
        # target). `.config/` only configures local test runners.
        if path == "Cargo.lock" or path.startswith(".cargo/"):
            domains["rust"] = True
            domains["platform"] = True
            domains["platform_runtime"] = True
            if path == "Cargo.lock":
                domains["android"] = True
            continue

        if path == "deny.toml" or path.startswith(".config/"):
            domains["rust"] = True
            domains["platform"] = True
            continue

        if path.startswith("crates/neha/fixtures/"):
            domains["rust"] = True
            domains["ui"] = True
            domains["desktop"] = True
            domains["android"] = True
            domains["platform"] = True
            continue

        if path.startswith("crates/"):
            domains["rust"] = True
            domains["platform"] = True
            if path.startswith(("crates/neha-p2p-ffi/", "crates/neha-p2p/", "crates/neha-net/")):
                domains["android"] = True
            if path == "crates/neha-computer-daemon/tests/fixtures/desktop-control-events.jsonl":
                domains["desktop"] = True
            if path.startswith(PLATFORM_RUNTIME_CRATE_PREFIXES):
                domains["platform_runtime"] = True
            if path in CHAOS_CRATE_FILES or path.startswith(CHAOS_CRATE_PREFIXES):
                domains["chaos"] = True
            continue

        if path.startswith("ui/src/generated/"):
            domains["ui"] = True
            domains["rust"] = True
            domains["platform"] = True
            continue

        if path.startswith("ui/"):
            domains["ui"] = True
            if path.startswith("ui/src/shared/desktop/"):
                domains["desktop"] = True
            if path == "ui/src/shared/styles/tokens.css":
                domains["android"] = True
                domains["desktop"] = True
            if path == "ui/pnpm-workspace.yaml" or path.startswith("ui/patches/"):
                domains["deploy"] = True
            continue

        if path == "apps/desktop/src/generated/endpoints.js":
            domains["desktop"] = True
            domains["rust"] = True
            continue

        if path.startswith("apps/desktop/"):
            domains["desktop"] = True
            continue

        if path == "apps/android/android/app/src/main/java/ai/neha/android/Endpoints.java":
            domains["android"] = True
            domains["rust"] = True
            continue

        if path.startswith("apps/android/") or path in ANDROID_SCRIPTS:
            domains["android"] = True
            if path in ANDROID_UI_CONTRACT_FILES:
                domains["ui"] = True
            continue

        if path.startswith("deploy/") or path == ".dockerignore":
            domains["deploy"] = True
            continue

        # The release gate's browser smoke runs in the release workflow only.
        if path.startswith("scripts/e2e/") or path == ".agents/skills/verify-neha/control-neha.mjs":
            # A syntax check runs in Preflight; a full browser run needs the
            # release build and stays in the release workflow.
            domains["e2e"] = True
            domains["workflows"] = True
            # The Board lanes gate is a UI checks step, not a release-only
            # smoke. Its script and dependency manifest must select that job.
            if path in {
                "scripts/e2e/board-lanes.mjs",
                "scripts/e2e/ui-geometry.mjs",
                "scripts/e2e/package.json",
                "scripts/e2e/pnpm-lock.yaml",
            }:
                domains["ui"] = True
            continue

        if path == "eng/s3.sh":
            domains["rust"] = True
            domains["chaos"] = True
            continue

        if path == "eng/test-chaos.sh":
            domains["chaos"] = True
            continue

        if path in {
            "eng/chaos-baseline.lock",
            "eng/chaos_baseline.py",
            "eng/test_chaos_baseline.py",
        }:
            domains["docs"] = True
            domains["rust"] = True
            domains["chaos"] = True
            continue

        if path == "eng/test_headless_watch.py":
            domains["platform"] = True
            domains["platform_runtime"] = True
            continue

        if path.startswith("eng/agent-desktop/"):
            domains["rust"] = True
            domains["desktop"] = True
            domains["platform"] = True
            domains["platform_runtime"] = True
            continue

        if path.startswith("eng/dsh-cua/") or path.startswith("eng/office-engine/"):
            domains["desktop"] = True
            continue

        if path.startswith("eng/office-runtime/"):
            # Embedded by the CLI and copied into the Space image.
            domains["desktop"] = True
            domains["rust"] = True
            domains["platform"] = True
            domains["platform_runtime"] = True
            domains["deploy"] = True
            continue

        if path in ARCH_SCRIPTS:
            domains["docs"] = True
            domains["rust"] = True
            continue

        if path in DOCS_SCRIPTS:
            domains["docs"] = True
            if path == "scripts/verify_release_draft.py":
                domains["deploy"] = True
            continue

        # Any unrecognized file fails closed so nothing slips past CI.
        return all_domains()

    return domains


def git_changed_paths(
    root: Path,
    base: str,
    head: str,
    *,
    require_merge_head: bool = False,
) -> list[str] | None:
    if not base or not head or base == ZERO_SHA:
        return None

    def has_commit(ref: str) -> bool:
        probe = subprocess.run(
            ["git", "cat-file", "-e", f"{ref}^{{commit}}"],
            cwd=root,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
        return probe.returncode == 0

    if require_merge_head and not has_commit(f"{head}^2"):
        return None

    if not has_commit(base):
        subprocess.run(
            ["git", "fetch", "--no-tags", "--depth=1", "origin", base],
            cwd=root,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
    if not has_commit(base) or not has_commit(head):
        return None

    diff = subprocess.run(
        ["git", "diff", "--name-only", "-z", "--no-renames", base, head],
        cwd=root,
        capture_output=True,
        check=False,
    )
    if diff.returncode != 0:
        return None
    return [entry.decode("utf-8") for entry in diff.stdout.split(b"\0") if entry]


def write_github_output(path: Path, domains: dict[str, bool]) -> None:
    with path.open("a", encoding="utf-8") as handle:
        for domain in DOMAINS:
            handle.write(f"{domain}={'true' if domains[domain] else 'false'}\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--base", default="", help="Base commit or ref")
    parser.add_argument("--head", default="HEAD", help="Head commit or ref")
    parser.add_argument(
        "--require-merge-head",
        action="store_true",
        help="Require HEAD to be a merge commit (fail closed if not)",
    )
    parser.add_argument(
        "--force-chaos",
        action="store_true",
        help="Force the chaos domain on (for example via a pull request label)",
    )
    parser.add_argument(
        "--force-platform-runtime",
        action="store_true",
        help=(
            "Force the platform runtime probe on (main pushes run the full probe "
            "instead of trusting a diff against an older green commit)"
        ),
    )
    parser.add_argument("--all", action="store_true", help="Enable every domain unconditionally")
    parser.add_argument("--paths", nargs="*", help="Explicit paths to classify instead of running git")
    parser.add_argument("--github-output", type=Path, help="Append key=value lines for GitHub Actions")
    parser.add_argument("--json", action="store_true", help="Emit JSON on stdout")
    args = parser.parse_args(argv)

    if args.all:
        domains = all_domains()
        reason = "forced full run"
    elif args.paths is not None:
        domains = classify_paths(args.paths)
        reason = f"{len(args.paths)} explicit path(s)"
    else:
        changed = git_changed_paths(
            args.root,
            args.base,
            args.head,
            require_merge_head=args.require_merge_head,
        )
        if changed is None:
            domains = all_domains()
            reason = f"base/head unavailable ({args.base or 'none'}..{args.head}); failing closed"
        elif not changed:
            domains = all_domains()
            reason = "empty diff; failing closed"
        else:
            domains = classify_paths(changed)
            reason = f"{len(changed)} changed path(s)"

    if args.force_chaos:
        domains["chaos"] = True
    if args.force_platform_runtime:
        domains["platform_runtime"] = True

    if args.github_output is not None:
        write_github_output(args.github_output, domains)

    if args.json:
        print(json.dumps(domains, sort_keys=True))
    else:
        active = [domain for domain in DOMAINS if domains[domain]]
        print(f"CI domains ({reason}): {', '.join(active)}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
