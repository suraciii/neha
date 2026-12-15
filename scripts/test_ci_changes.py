#!/usr/bin/env python3
"""Self-check for scripts/ci_changes.py.

Path classification gates which CI jobs run. Each case verifies a real domain
boundary and confirms that unrecognized or ambiguous inputs fail closed.

Run with: python3 scripts/test_ci_changes.py
"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

from ci_changes import DOMAINS, all_domains, classify_paths

SCRIPT = Path(__file__).resolve().with_name("ci_changes.py")


def active(domains: dict[str, bool]) -> set[str]:
    return {name for name, enabled in domains.items() if enabled}


def test_pure_docs_skips_code_builds() -> None:
    paths = [
        "README.md",
        "SECURITY.md",
        "CONTEXT.md",
        "docs/building.md",
        "specs/space/README.md",
        "eng/testing.md",
        "eng/agent-desktop/README.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        ".github/ISSUE_TEMPLATE/bug_report.yml",
        ".agents/skills/verify-neha/SKILL.md",
        ".agents/skills/verify-neha/features/onboarding-chat.md",
        ".agents/skills/verify-formal-neha/SKILL.md",
    ]
    assert active(classify_paths(paths)) == {"docs"}
    for arch_script in ("scripts/check_arch.py", "scripts/test_check_arch.py"):
        assert active(classify_paths([arch_script])) == {"docs", "rust"}, arch_script


def test_ui_only_skips_rust_and_shells() -> None:
    assert active(classify_paths(["ui/src/pages/chat/ui/ChatPage.tsx"])) == {"docs", "ui"}


def test_generated_wire_types_runs_ui_and_rust() -> None:
    assert active(classify_paths(["ui/src/generated/surface.ts"])) == {
        "docs",
        "ui",
        "rust",
        "platform",
    }


def test_non_cluster_rust_skips_chaos_and_ui() -> None:
    for path in (
        "crates/neha-computer/src/local.rs",
        "crates/neha-space/src/commands/bots.rs",
        "crates/neha-space/src/store/postgres.rs",
        "crates/neha-space/src/entities/dto.rs",
        "crates/neha-space/src/projection/mutate.rs",
        "Cargo.lock",
        "deny.toml",
        ".config/nextest.toml",
    ):
        assert active(classify_paths([path])) == {
            "docs",
            "rust",
            "platform",
        }, path


def test_cluster_rust_enables_chaos() -> None:
    for path in (
        "crates/neha-space/src/schema.rs",
        "crates/neha-space/src/postgres/lease.rs",
        "crates/neha-host/src/runtime/lifecycle.rs",
        "crates/neha-space/src/server/startup.rs",
        "crates/neha-space/src/workers.rs",
        "crates/neha-gateway/src/lib.rs",
        "crates/neha-sql/src/lib.rs",
        "crates/neha-sql/src/postgres.rs",
        "crates/neha-app/tests/chaos/mod.rs",
        "rust-toolchain.toml",
    ):
        assert active(classify_paths([path])) == {"docs", "rust", "chaos", "platform"}, path


def test_shells_deploy_and_auxiliary_workflows_stay_scoped() -> None:
    assert active(classify_paths(["apps/desktop/src/main.js"])) == {"docs", "desktop"}
    assert active(classify_paths(["apps/android/www/chooser.js"])) == {"docs", "android"}
    assert active(classify_paths(["scripts/android_release.py"])) == {"docs", "android"}
    assert active(classify_paths(["deploy/k8s/tests/audit.py"])) == {"docs", "deploy"}
    assert active(classify_paths([".github/workflows/nightly.yml"])) == {"docs", "workflows"}
    assert active(classify_paths(["scripts/e2e/smoke.mjs"])) == {
        "docs",
        "workflows",
        "e2e",
    }
    assert active(classify_paths([".agents/skills/verify-neha/control-neha.mjs"])) == {
        "docs",
        "workflows",
        "e2e",
    }
    assert active(classify_paths(["eng/test_headless_watch.py"])) == {"docs", "platform"}


def test_root_cargo_manifest_triggers_version_consumers() -> None:
    assert active(classify_paths(["Cargo.toml"])) == {
        "docs",
        "rust",
        "platform",
        "desktop",
        "android",
        "deploy",
    }


def test_ci_infrastructure_and_unknown_paths_fail_closed() -> None:
    expected = set(DOMAINS)
    for path in (
        ".github/workflows/ci.yml",
        ".github/workflows/cross-platform.yml",
        "Justfile",
        "scripts/verify.py",
        "scripts/ci_changes.py",
    ):
        assert active(classify_paths([path])) == expected, path
    assert active(
        classify_paths(
            [
                "scripts/ci_changed.py",
                "scripts/doctor.py",
                "scripts/install.py",
                "scripts/test_local_dx.py",
            ]
        )
    ) == {"docs"}
    assert active(classify_paths(["crates/neha/README.md"])) == {"docs", "rust", "platform"}
    assert classify_paths([".agents/README.md"]) == all_domains()
    assert classify_paths([".agents/skills/verify-neha/other.mjs"]) == all_domains()
    assert classify_paths(["unexpected-new-root-file.txt"]) == all_domains()
    assert classify_paths([]) == all_domains()
    assert classify_paths(["", "   "]) == all_domains()


def test_git_diff_and_github_output() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        subprocess.run(["git", "init", "-q"], cwd=root, check=True)
        subprocess.run(["git", "config", "user.email", "ci@example.com"], cwd=root, check=True)
        subprocess.run(["git", "config", "user.name", "CI"], cwd=root, check=True)
        (root / "docs").mkdir()
        (root / "docs" / "guide.md").write_text("# Guide\n", encoding="utf-8")
        subprocess.run(["git", "add", "docs/guide.md"], cwd=root, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=root, check=True)
        base = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()

        (root / "docs" / "guide.md").write_text("# Guide\n\nUpdated.\n", encoding="utf-8")
        subprocess.run(["git", "add", "docs/guide.md"], cwd=root, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "docs"], cwd=root, check=True)
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()

        output_file = root / "gh_out.txt"
        run = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--root",
                str(root),
                "--base",
                base,
                "--head",
                head,
                "--github-output",
                str(output_file),
                "--json",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        parsed = json.loads(run.stdout)
        assert active(parsed) == {"docs"}
        lines = dict(line.split("=", 1) for line in output_file.read_text().splitlines())
        assert lines["docs"] == "true"
        assert lines["rust"] == "false"
        assert lines["ui"] == "false"

        # Missing base fails closed.
        fallback = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--root",
                str(root),
                "--base",
                "0" * 40,
                "--head",
                head,
                "--json",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        assert json.loads(fallback.stdout) == all_domains()

        # Non-merge HEAD fails closed when --require-merge-head is set.
        non_merge = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--root",
                str(root),
                "--base",
                base,
                "--head",
                head,
                "--require-merge-head",
                "--json",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        assert json.loads(non_merge.stdout) == all_domains()

        # Empty diff (base == head) fails closed.
        empty_diff = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--root",
                str(root),
                "--base",
                head,
                "--head",
                head,
                "--json",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        assert json.loads(empty_diff.stdout) == all_domains()

        # Real merge commit succeeds under --require-merge-head.
        subprocess.run(["git", "checkout", "-q", "-b", "topic", base], cwd=root, check=True)
        (root / "ui").mkdir()
        (root / "ui" / "app.ts").write_text("export const x = 1;\n", encoding="utf-8")
        subprocess.run(["git", "add", "ui/app.ts"], cwd=root, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "ui"], cwd=root, check=True)
        subprocess.run(["git", "checkout", "-q", "-"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--no-ff", "topic", "-m", "merge topic"], cwd=root, check=True)
        merge_head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
        merge_check = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--root",
                str(root),
                "--base",
                "HEAD^1",
                "--head",
                merge_head,
                "--require-merge-head",
                "--json",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        assert active(json.loads(merge_check.stdout)) == {"docs", "ui"}

        # --force-chaos turns chaos on without enabling unrelated domains.
        forced_chaos = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--root",
                str(root),
                "--base",
                base,
                "--head",
                head,
                "--force-chaos",
                "--json",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        assert active(json.loads(forced_chaos.stdout)) == {"docs", "chaos"}


def main() -> int:
    tests = [
        test_pure_docs_skips_code_builds,
        test_ui_only_skips_rust_and_shells,
        test_generated_wire_types_runs_ui_and_rust,
        test_non_cluster_rust_skips_chaos_and_ui,
        test_cluster_rust_enables_chaos,
        test_shells_deploy_and_auxiliary_workflows_stay_scoped,
        test_root_cargo_manifest_triggers_version_consumers,
        test_ci_infrastructure_and_unknown_paths_fail_closed,
        test_git_diff_and_github_output,
    ]
    for test in tests:
        test()
    print(f"ci_changes self-check passed: {len(tests)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
