#!/usr/bin/env python3
"""Run only the local gate recipes affected by current branch and working-tree changes.

Uses scripts/ci_changes.py as the single source of truth for path-to-domain mapping.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

from ci_changes import DOMAINS, all_domains, classify_paths

ROOT = Path(__file__).resolve().parent.parent


def git_output(root: Path, *args: str) -> bytes | None:
    completed = subprocess.run(
        ["git", *args],
        cwd=root,
        capture_output=True,
        check=False,
    )
    if completed.returncode != 0:
        return None
    return completed.stdout


def resolve_base_ref(root: Path, requested: str | None) -> str | None:
    candidates = [requested] if requested else ["origin/main", "main"]
    for ref in candidates:
        if not ref:
            continue
        if git_output(root, "cat-file", "-e", f"{ref}^{{commit}}") is not None:
            return ref
    return None


def local_changed_paths(root: Path, base: str | None) -> tuple[str | None, list[str] | None]:
    resolved_base = resolve_base_ref(root, base)
    if resolved_base is None:
        return None, None

    merge_base_raw = git_output(root, "merge-base", resolved_base, "HEAD")
    if merge_base_raw is None:
        return resolved_base, None
    merge_base = merge_base_raw.decode("utf-8").strip()

    paths: set[str] = set()
    # Committed + staged + unstaged tracked changes relative to merge-base.
    diff_raw = git_output(root, "diff", "--name-only", "-z", "--no-renames", merge_base)
    if diff_raw is None:
        return resolved_base, None
    for entry in diff_raw.split(b"\0"):
        if entry:
            paths.add(entry.decode("utf-8"))

    # Untracked, non-ignored files.
    untracked_raw = git_output(root, "ls-files", "--others", "--exclude-standard", "-z")
    if untracked_raw is None:
        return resolved_base, None
    for entry in untracked_raw.split(b"\0"):
        if entry:
            paths.add(entry.decode("utf-8"))

    return resolved_base, sorted(paths)


def needs_android_ffi_bindings_check(changed_paths: list[str] | None) -> bool:
    if not changed_paths:
        return False
    return any(
        path.startswith("crates/neha-p2p-ffi/") or Path(path).name == "neha_p2p_ffi.kt"
        for path in changed_paths
    )


def recipes_for_domains(
    domains: dict[str, bool],
    *,
    checks_only: bool = False,
    changed_paths: list[str] | None = None,
    fail_closed: bool = False,
) -> list[str]:
    recipes: list[str] = []
    if domains.get("docs"):
        recipes.append("checks-docs")
    if domains.get("rust"):
        recipes.append("checks-rust")
    if domains.get("ui"):
        recipes.append("ui-check")
    if domains.get("desktop"):
        recipes.append("desktop-check")
    if domains.get("android"):
        recipes.append("checks-android")
    if domains.get("android") and (
        fail_closed or needs_android_ffi_bindings_check(changed_paths)
    ):
        recipes.append("check-android-ffi-bindings")
    if domains.get("deploy"):
        recipes.append("test-deploy")
    if domains.get("rust") and not checks_only:
        recipes.append("test")
        recipes.append("test-default-features")
    return recipes


def plan_local_ci(
    root: Path,
    *,
    base: str | None = None,
    checks_only: bool = False,
) -> dict[str, object]:
    resolved_base, changed = local_changed_paths(root, base)
    if changed is None:
        domains = all_domains()
        reason = f"base ref unavailable ({base or 'origin/main'}); failing closed"
        recipes = recipes_for_domains(domains, checks_only=checks_only, fail_closed=True)
    elif not changed:
        domains = {domain: False for domain in DOMAINS}
        reason = f"no changed paths relative to {resolved_base}"
        recipes = []
    else:
        domains = classify_paths(changed)
        reason = f"{len(changed)} changed path(s) relative to {resolved_base}"
        recipes = recipes_for_domains(
            domains, checks_only=checks_only, changed_paths=changed
        )

    notes: list[str] = []
    if domains.get("chaos"):
        notes.append("chaos domain affected; run `just test-chaos` if testing failover/rollout")
    if domains.get("e2e"):
        notes.append("e2e domain affected; run `just smoke` to exercise the real entry point")

    return {
        "base": resolved_base,
        "reason": reason,
        "changed_paths": changed if changed is not None else [],
        "domains": domains,
        "recipes": recipes,
        "notes": notes,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root")
    parser.add_argument("--base", default=None, help="Base git ref (default: origin/main, then main)")
    parser.add_argument(
        "--checks-only",
        action="store_true",
        help="Run only static/domain checks and skip `just test`",
    )
    parser.add_argument("--dry-run", action="store_true", help="Print the planned recipes without running")
    parser.add_argument("--json", action="store_true", help="Emit the plan as JSON (implies --dry-run)")
    args = parser.parse_args(argv)

    root = args.root.resolve()
    plan = plan_local_ci(root, base=args.base, checks_only=args.checks_only)

    if args.json:
        print(json.dumps(plan, indent=2))
        return 0

    recipes: list[str] = plan["recipes"]  # type: ignore[assignment]
    active_domains = [d for d in DOMAINS if plan["domains"][d]]  # type: ignore[index]
    print(f"ci-changed ({plan['reason']})")
    if active_domains:
        print(f"  domains: {', '.join(active_domains)}")
    if not recipes:
        print("  recipes: none (run `just ci` for the full gate)")
        return 0
    print(f"  recipes: {', '.join(recipes)}")
    for note in plan["notes"]:  # type: ignore[union-attr]
        print(f"  note: {note}")

    if args.dry_run:
        return 0

    for recipe in recipes:
        print(f"==> just {recipe}", flush=True)
        completed = subprocess.run(["just", recipe], cwd=root, check=False)
        if completed.returncode != 0:
            return completed.returncode
    return 0


if __name__ == "__main__":
    sys.exit(main())
