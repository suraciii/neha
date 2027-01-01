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
        "README.en.md",
        "CHANGELOG.md",
        "CHANGELOG.zh-CN.md",
        "CODE_OF_CONDUCT.md",
        "SECURITY.md",
        "CONTEXT.md",
        "llms.txt",
        "docs/building.md",
        "specs/space/README.md",
        "eng/testing.md",
        "eng/agent-desktop/README.md",
        "eng/dsh-cua/README.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        ".github/ISSUE_TEMPLATE/bug_report.yml",
        ".agents/skills/verify-neha/SKILL.md",
        ".agents/skills/verify-neha/features/onboarding-chat.md",
        ".agents/skills/verify-formal-neha/SKILL.md",
    ]
    assert active(classify_paths(paths)) == {"docs"}
    for arch_script in (
        "scripts/check_arch.py",
        "scripts/check_test_hygiene.py",
        "scripts/test_check_arch.py",
        "scripts/test_check_test_hygiene.py",
    ):
        assert active(classify_paths([arch_script])) == {"docs", "rust"}, arch_script


def test_doctest_scanner_scripts_are_registered() -> None:
    assert active(classify_paths(["scripts/doctest_scan.py"])) == {"docs", "rust"}
    assert active(classify_paths(["scripts/test_doctest_scan.py"])) == {"docs"}


def test_ui_only_skips_rust_and_shells() -> None:
    assert active(classify_paths(["ui/src/pages/chat/ui/ChatPage.tsx"])) == {"docs", "ui"}


def test_generated_wire_types_runs_ui_and_rust() -> None:
    assert active(classify_paths(["ui/src/generated/surface.ts"])) == {
        "docs",
        "ui",
        "rust",
        "platform",
    }
    assert active(classify_paths(["apps/desktop/src/generated/endpoints.js"])) == {
        "docs",
        "desktop",
        "rust",
    }
    assert active(
        classify_paths(["apps/android/android/app/src/main/java/ai/neha/android/Endpoints.java"])
    ) == {
        "docs",
        "android",
        "rust",
    }


def test_shared_cross_runtime_fixtures_enable_all_consumers() -> None:
    assert active(classify_paths(["crates/neha/fixtures/cross-runtime-parity.json"])) == {
        "docs",
        "rust",
        "ui",
        "desktop",
        "android",
        "platform",
    }


def test_cross_stack_contract_files_enable_consumers() -> None:
    for path in (
        "ui/src/shared/desktop/spaces.ts",
        "ui/src/shared/desktop/errors.ts",
        "ui/src/shared/desktop/companion.ts",
    ):
        assert active(classify_paths([path])) == {"docs", "ui", "desktop"}, path

    assert active(classify_paths(["ui/src/shared/styles/tokens.css"])) == {
        "docs",
        "ui",
        "android",
        "desktop",
    }

    for path in ("ui/pnpm-workspace.yaml", "ui/patches/example.patch"):
        assert active(classify_paths([path])) == {"docs", "ui", "deploy"}, path

    assert active(
        classify_paths(["crates/neha-computer-daemon/tests/fixtures/desktop-control-events.jsonl"])
    ) == {
        "docs",
        "rust",
        "platform",
        "platform_runtime",
        "desktop",
    }

    for path in (
        "apps/android/android/app/src/main/java/ai/neha/android/MainActivity.java",
        "apps/android/android/app/src/main/java/ai/neha/android/VoiceCallSignal.java",
        "apps/android/www/styles.css",
    ):
        assert active(classify_paths([path])) == {"docs", "android", "ui"}, path


def test_non_cluster_rust_skips_chaos_and_ui() -> None:
    assert active(classify_paths(["crates/neha-space/src/commands/bots.rs"])) == {
        "docs",
        "rust",
        "platform",
    }
    assert active(classify_paths(["crates/neha-computer/src/local.rs"])) == {
        "docs",
        "rust",
        "platform",
        "platform_runtime",
    }
    assert active(classify_paths(["Cargo.lock"])) == {
        "docs",
        "rust",
        "platform",
        "platform_runtime",
        "android",
    }
    for path in ("deny.toml", ".config/nextest.toml"):
        assert active(classify_paths([path])) == {
            "docs",
            "rust",
            "platform",
        }, path


def test_cluster_rust_enables_chaos() -> None:
    for path in (
        "crates/neha-record/src/entities/dto.rs",
        "crates/neha-record/src/projection/mutate.rs",
        "crates/neha-record-sql/src/schema.rs",
        "crates/neha-record-sql/src/postgres/lease.rs",
        "crates/neha-record-sql/src/store/postgres.rs",
        "crates/neha-host/src/control_plane/mod.rs",
        "crates/neha-deployment/src/runtime/lifecycle.rs",
        "crates/neha-deployment/src/postgres/mod.rs",
        "crates/neha-space/src/server/startup.rs",
        "crates/neha-space/src/workers.rs",
        "crates/neha-space/src/workers/archive.rs",
        "crates/neha-space/src/postgres/mod.rs",
        "crates/neha-space/src/space/workers.rs",
        "crates/neha-space/src/space/workers/archive.rs",
        "crates/neha-space/src/workers/reset.rs",
        "crates/neha-gateway/src/lib.rs",
        "crates/neha-sql/src/lib.rs",
        "crates/neha-sql/src/postgres.rs",
    ):
        assert active(classify_paths([path])) == {"docs", "rust", "chaos", "platform"}, path
    for path in (
        "crates/neha-app/tests/chaos/mod.rs",
        "crates/neha/src/record.rs",
        "crates/neha/src/record/data/run.rs",
        "crates/neha/src/schema.rs",
    ):
        assert active(classify_paths([path])) == {
            "docs",
            "rust",
            "chaos",
            "platform",
            "platform_runtime",
        }, path
    assert active(classify_paths(["rust-toolchain.toml"])) == {
        "docs",
        "rust",
        "chaos",
        "platform",
        "platform_runtime",
        "deploy",
    }


def test_former_chaos_paths_no_longer_enable_chaos() -> None:
    # The Deployment root and the backend-neutral single-writer guard are
    # ordinary service code; neither drives the chaos domain.
    assert active(classify_paths(["crates/neha-space/src/ownership.rs"])) == {
        "docs",
        "rust",
        "platform",
    }
    assert active(classify_paths(["crates/neha-app/src/host.rs"])) == {
        "docs",
        "rust",
        "platform",
        "platform_runtime",
    }


def test_platform_runtime_covers_the_neha_binary_and_probe() -> None:
    for path in (
        "crates/neha/src/computer.rs",
        "crates/neha-computer/src/local.rs",
        "crates/neha-sandbox/src/lib.rs",
        "crates/neha-mcp/src/lib.rs",
        "crates/neha-app/src/main.rs",
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        ".cargo/config.toml",
        "eng/test_headless_watch.py",
        "eng/agent-desktop/checksums-v1.4.1.txt",
    ):
        domains = classify_paths([path])
        assert domains["platform"], path
        assert domains["platform_runtime"], path


def test_service_crate_changes_skip_the_platform_runtime_probe() -> None:
    for path in (
        "crates/neha-space/src/commands/bots.rs",
        "crates/neha-host/src/control_plane/mod.rs",
        "crates/neha-deployment/src/runtime/lifecycle.rs",
        "crates/neha-gateway/src/lib.rs",
        "crates/neha-sql/src/lib.rs",
        "crates/neha-record/src/state.rs",
        "crates/neha-record-sql/src/schema.rs",
        "crates/neha-wire/src/lib.rs",
        "crates/neha-loop/src/lib.rs",
        "deny.toml",
        ".config/nextest.toml",
    ):
        domains = classify_paths([path])
        assert domains["platform"], path
        assert not domains["platform_runtime"], path


def test_shells_deploy_and_auxiliary_workflows_stay_scoped() -> None:
    assert active(classify_paths(["apps/desktop/src/main.js"])) == {"docs", "desktop"}
    assert active(classify_paths(["apps/android/www/chooser.js"])) == {"docs", "android"}
    assert active(classify_paths(["scripts/android_release.py"])) == {"docs", "android"}
    for crate in ("neha-p2p-ffi", "neha-p2p", "neha-net"):
        assert active(classify_paths([f"crates/{crate}/src/lib.rs"])) == {
            "docs",
            "rust",
            "platform",
            "android",
        }, crate
    assert active(classify_paths(["eng/chaos-baseline.lock"])) == {
        "docs",
        "rust",
        "chaos",
    }
    assert active(classify_paths(["eng/chaos_baseline.py"])) == {
        "docs",
        "rust",
        "chaos",
    }
    assert active(classify_paths(["eng/test_chaos_baseline.py"])) == {
        "docs",
        "rust",
        "chaos",
    }
    assert active(classify_paths(["deploy/k8s/tests/audit.py"])) == {"docs", "deploy"}
    assert active(classify_paths(["deploy/tests/test_cluster_scripts.py"])) == {
        "docs",
        "deploy",
    }
    for wf in (
        ".github/workflows/nightly.yml",
        ".github/workflows/release.yml",
        ".github/workflows/release-promote.yml",
        ".github/workflows/distribute-cdn.yml",
    ):
        assert active(classify_paths([wf])) == {"docs", "workflows", "deploy"}, wf
    assert active(classify_paths([".github/workflows/stable-canary.yml"])) == {
        "docs",
        "workflows",
    }
    assert active(classify_paths(["scripts/verify_release_draft.py"])) == {
        "docs",
        "deploy",
    }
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
    assert active(classify_paths(["eng/test_headless_watch.py"])) == {
        "docs",
        "platform",
        "platform_runtime",
    }


def test_board_lanes_browser_gate_selects_ui_checks() -> None:
    for path in (
        "ui/browser/board-lanes.tsx",
        "ui/browser/ui-geometry.tsx",
        "ui/vite.browser.config.ts",
    ):
        assert active(classify_paths([path])) == {"docs", "ui"}, path
    for path in (
        "scripts/e2e/board-lanes.mjs",
        "scripts/e2e/ui-geometry.mjs",
        "scripts/e2e/package.json",
        "scripts/e2e/pnpm-lock.yaml",
    ):
        assert active(classify_paths([path])) == {"docs", "workflows", "e2e", "ui"}, path
    # The release smoke keeps its existing release-only scope.
    assert active(classify_paths(["scripts/e2e/smoke.mjs"])) == {
        "docs",
        "workflows",
        "e2e",
    }


def test_root_cargo_manifest_triggers_version_consumers() -> None:
    assert active(classify_paths(["Cargo.toml"])) == {
        "docs",
        "rust",
        "platform",
        "platform_runtime",
        "desktop",
        "android",
        "deploy",
    }


def test_pinned_helper_distributions_run_desktop_checks() -> None:
    for path in (
        "eng/dsh-cua/checksums-v0.4.0-alpha.1.txt",
        "eng/dsh-cua/install.ps1",
        "eng/dsh-cua/install.sh",
        "eng/dsh-cua/manifest-v0.4.0-alpha.1.json",
        "eng/office-engine/manifest-v1.json",
    ):
        assert active(classify_paths([path])) == {"docs", "desktop"}, path
    assert active(classify_paths(["eng/office-runtime/manifest-v1.json"])) == {
        "docs", "desktop", "rust", "deploy", "platform", "platform_runtime",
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
                "scripts/distribute_cdn.py",
                "scripts/doctor.py",
                "scripts/download_nightly.py",
                "scripts/install.py",
                "scripts/release_prep.py",
                "scripts/test_distribute_cdn.py",
                "scripts/test_download_nightly.py",
                "scripts/test_local_dx.py",
                "scripts/test_release_prep.py",
                "scripts/test_verify_release_draft.py",
            ]
        )
    ) == {"docs"}
    assert active(classify_paths(["crates/neha/README.md"])) == {
        "docs",
        "rust",
        "platform",
        "platform_runtime",
    }
    assert classify_paths([".agents/README.md"]) == all_domains()
    assert classify_paths([".agents/skills/verify-neha/other.mjs"]) == all_domains()
    assert classify_paths(["unexpected-new-root-file.txt"]) == all_domains()
    assert classify_paths([]) == all_domains()
    assert classify_paths(["", "   "]) == all_domains()


def test_platform_runtime_fails_closed_and_can_be_forced() -> None:
    for path in (
        "unexpected-new-root-file.txt",
        ".github/workflows/ci.yml",
        ".github/workflows/cross-platform.yml",
        "Justfile",
    ):
        assert classify_paths([path])["platform_runtime"], path
    assert all_domains()["platform_runtime"]

    # A main push forces the probe on rather than trusting an older green commit
    # whose diff only touches a service crate.
    forced = subprocess.run(
        [
            sys.executable,
            str(SCRIPT),
            "--paths",
            "crates/neha-space/src/lib.rs",
            "--force-platform-runtime",
            "--json",
        ],
        capture_output=True,
        text=True,
        check=True,
    )
    domains = json.loads(forced.stdout)
    assert domains["rust"] is True
    assert domains["platform"] is True
    assert domains["platform_runtime"] is True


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
        assert lines["platform"] == "false"
        assert lines["platform_runtime"] == "false"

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
        test_doctest_scanner_scripts_are_registered,
        test_ui_only_skips_rust_and_shells,
        test_generated_wire_types_runs_ui_and_rust,
        test_shared_cross_runtime_fixtures_enable_all_consumers,
        test_cross_stack_contract_files_enable_consumers,
        test_non_cluster_rust_skips_chaos_and_ui,
        test_cluster_rust_enables_chaos,
        test_former_chaos_paths_no_longer_enable_chaos,
        test_platform_runtime_covers_the_neha_binary_and_probe,
        test_service_crate_changes_skip_the_platform_runtime_probe,
        test_shells_deploy_and_auxiliary_workflows_stay_scoped,
        test_board_lanes_browser_gate_selects_ui_checks,
        test_root_cargo_manifest_triggers_version_consumers,
        test_pinned_helper_distributions_run_desktop_checks,
        test_ci_infrastructure_and_unknown_paths_fail_closed,
        test_platform_runtime_fails_closed_and_can_be_forced,
        test_git_diff_and_github_output,
    ]
    for test in tests:
        test()
    print(f"ci_changes self-check passed: {len(tests)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
