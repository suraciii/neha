#!/usr/bin/env python3
"""Unit tests for scripts/release_prep.py."""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import release_prep


VALID_PUBKEY_RS = """\
pub const OFFICIAL_RELEASE_PUBKEY: [u8; 32] = [
    0xb0, 0x9e, 0x81, 0xde, 0x58, 0x0f, 0x14, 0xad, 0x73, 0x23, 0x33, 0x3d, 0xf2, 0x7a, 0x8d, 0x1f,
    0xdd, 0x0e, 0xe6, 0xf0, 0xd0, 0x3d, 0x0a, 0xb7, 0x67, 0x37, 0x5e, 0x6c, 0xce, 0x98, 0xd6, 0x48,
];
"""

SAMPLE_CARGO = """\
[workspace]
members = ["crates/neha"]

[workspace.package]
version = "2026.12.1"
edition = "2024"

[workspace.dependencies]
anyhow = "1"
"""

SAMPLE_ANDROID_PKG = """\
{
  "name": "neha-android",
  "version": "2026.12.1",
  "private": true
}
"""

SAMPLE_CHANGELOG = """\
# Changelog

Neha uses calendar versioning.

## Unreleased

### Added

- Offline Bot template sharing.

## 2026.12.0 - 2026-12-01

### Added

- Initial release.
"""


SAMPLE_CARGO_LOCK = """\
version = 4

[[package]]
name = "neha"
version = "2026.12.1"
"""


def write_fixture(
    root: Path,
    *,
    pubkey_rs: str = VALID_PUBKEY_RS,
    version: str = "2026.12.1",
    lock_version: str | None = None,
) -> None:
    (root / "Cargo.toml").write_text(
        SAMPLE_CARGO.replace("2026.12.1", version), encoding="utf-8"
    )
    (root / "Cargo.lock").write_text(
        SAMPLE_CARGO_LOCK.replace("2026.12.1", lock_version or version),
        encoding="utf-8",
    )
    android_pkg = root / "apps/android/package.json"
    android_pkg.parent.mkdir(parents=True, exist_ok=True)
    android_pkg.write_text(
        SAMPLE_ANDROID_PKG.replace("2026.12.1", version), encoding="utf-8"
    )
    manifest_rs = root / "crates/neha-crypto/src/release_manifest.rs"
    manifest_rs.parent.mkdir(parents=True, exist_ok=True)
    manifest_rs.write_text(pubkey_rs, encoding="utf-8")
    (root / "CHANGELOG.md").write_text(
        SAMPLE_CHANGELOG.replace("2026.12.0", version), encoding="utf-8"
    )


def make_online_runner(
    root: Path,
    *,
    branch: str = "main",
    head_sha: str = "a" * 40,
    secrets: tuple[str, ...] = release_prep.REQUIRED_ONLINE_SECRETS,
    variables: dict[str, str] | None = None,
    compare_status: str = "identical",
    release_branch_compare_status: str | None = None,
    release_branch_compare_error: str | None = None,
    remote_tag_exists: bool = False,
    remote_tag_error: str | None = None,
    ci_runs: list[dict[str, str]] | None = None,
    ci_runs_by_branch: dict[str, list[dict[str, str]]] | None = None,
    ci_runs_by_branch_workflow: dict[tuple[str, str], list[dict[str, str]]] | None = None,
    release_view: subprocess.CompletedProcess[str] | None = None,
):
    runs_payload = (
        [{"conclusion": "success", "event": "push"}] if ci_runs is None else ci_runs
    )
    vars_payload = [
        {"name": name, "value": value} for name, value in (variables or {}).items()
    ]

    def fake_run(
        cmd: list[str], *, cwd: Path = root, check: bool = True
    ) -> subprocess.CompletedProcess[str]:
        if cmd[:3] == ["git", "status", "--porcelain"]:
            return subprocess.CompletedProcess(cmd, 0, "", "")
        if cmd[:3] == ["git", "rev-parse", "--abbrev-ref"]:
            return subprocess.CompletedProcess(cmd, 0, f"{branch}\n", "")
        if cmd[:3] == ["git", "rev-parse", "HEAD"]:
            return subprocess.CompletedProcess(cmd, 0, f"{head_sha}\n", "")
        if cmd[:4] == ["git", "rev-parse", "--verify", "--quiet"]:
            if cmd[4] == f"origin/{branch}":
                return subprocess.CompletedProcess(cmd, 0, f"{head_sha}\n", "")
            return subprocess.CompletedProcess(cmd, 1, "", "")
        if cmd[:3] == ["gh", "secret", "list"]:
            payload = [{"name": name} for name in secrets]
            return subprocess.CompletedProcess(cmd, 0, json.dumps(payload), "")
        if cmd[:3] == ["gh", "variable", "list"]:
            return subprocess.CompletedProcess(cmd, 0, json.dumps(vars_payload), "")
        if cmd[:2] == ["gh", "api"] and "/compare/refs/heads/main..." in cmd[2]:
            return subprocess.CompletedProcess(
                cmd, 0, json.dumps({"status": compare_status}), ""
            )
        if cmd[:2] == ["gh", "api"] and "/compare/refs/heads/release/" in cmd[2]:
            if release_branch_compare_error is not None:
                return subprocess.CompletedProcess(cmd, 1, "", release_branch_compare_error)
            if release_branch_compare_status is None:
                return subprocess.CompletedProcess(
                    cmd,
                    1,
                    json.dumps({"message": "Not Found", "status": "404"}),
                    "gh: Not Found (HTTP 404)",
                )
            return subprocess.CompletedProcess(
                cmd, 0, json.dumps({"status": release_branch_compare_status}), ""
            )
        if cmd[:2] == ["gh", "api"] and "/git/ref/tags/" in cmd[2]:
            if remote_tag_error is not None:
                return subprocess.CompletedProcess(cmd, 1, "", remote_tag_error)
            if remote_tag_exists:
                return subprocess.CompletedProcess(
                    cmd, 0, json.dumps({"ref": "refs/tags/v2026.12.1"}), ""
                )
            return subprocess.CompletedProcess(
                cmd,
                1,
                json.dumps({"message": "Not Found", "status": "404"}),
                "gh: Not Found (HTTP 404)",
            )
        if cmd[:3] == ["gh", "run", "list"]:
            if ci_runs_by_branch_workflow is not None:
                branch_idx = cmd.index("--branch") + 1
                workflow_idx = cmd.index("--workflow") + 1
                wf_runs = ci_runs_by_branch_workflow.get(
                    (cmd[branch_idx], cmd[workflow_idx]), []
                )
                return subprocess.CompletedProcess(cmd, 0, json.dumps(wf_runs), "")
            if ci_runs_by_branch is not None:
                branch_idx = cmd.index("--branch") + 1
                branch_runs = ci_runs_by_branch.get(cmd[branch_idx], [])
                return subprocess.CompletedProcess(cmd, 0, json.dumps(branch_runs), "")
            return subprocess.CompletedProcess(cmd, 0, json.dumps(runs_payload), "")
        if cmd[:3] == ["gh", "release", "view"]:
            if release_view is not None:
                return release_view
            return subprocess.CompletedProcess(cmd, 1, "", "release not found")
        raise AssertionError(f"unexpected command: {cmd}")

    return fake_run


class ReleasePrepTests(unittest.TestCase):
    def test_parse_official_pubkey_handles_array_and_zero_placeholder(self) -> None:
        parsed = release_prep.parse_official_release_pubkey(VALID_PUBKEY_RS)
        self.assertEqual(len(parsed), 32)
        self.assertEqual(parsed[0], 0xB0)
        self.assertEqual(parsed[-1], 0x48)

        zeros = release_prep.parse_official_release_pubkey(
            "pub const OFFICIAL_RELEASE_PUBKEY: [u8; 32] = [0_u8; 32];"
        )
        self.assertEqual(zeros, bytes(32))

    def test_check_fails_when_official_pubkey_is_zero(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(
                root,
                pubkey_rs="pub const OFFICIAL_RELEASE_PUBKEY: [u8; 32] = [0_u8; 32];\n",
            )
            with self.assertRaisesRegex(release_prep.PrepError, "all-zero placeholder"):
                release_prep.run_check(root=root, skip_git=True)

    def test_check_fails_when_android_package_version_drifts(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            (root / "apps/android/package.json").write_text(
                SAMPLE_ANDROID_PKG.replace("2026.12.1", "2026.12.0"), encoding="utf-8"
            )
            with self.assertRaisesRegex(release_prep.PrepError, "match Cargo.toml"):
                release_prep.run_check(root=root, skip_git=True)

    def test_check_fails_when_changelog_has_no_entries(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            (root / "CHANGELOG.md").write_text(
                "# Changelog\n\n## Unreleased\n\n## 2026.12.0 - 2026-12-01\n\n- Old\n",
                encoding="utf-8",
            )
            with self.assertRaisesRegex(release_prep.PrepError, "release note entries"):
                release_prep.run_check(root=root, skip_git=True)

    def test_cut_updates_versions_and_changelog_idempotently(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.1")
            release_prep.update_cargo_workspace_version(root / "Cargo.toml", "2026.12.2")
            release_prep.update_android_package_version(
                root / "apps/android/package.json", "2026.12.2"
            )
            changed = release_prep.cut_changelog(
                root / "CHANGELOG.md", "2026.12.2", "2026-12-26"
            )
            self.assertTrue(changed)
            # Re-cutting the same version is a no-op for CHANGELOG.md.
            self.assertFalse(
                release_prep.cut_changelog(root / "CHANGELOG.md", "2026.12.2", "2026-12-26")
            )

            cargo = (root / "Cargo.toml").read_text(encoding="utf-8")
            self.assertIn('version = "2026.12.2"', cargo)
            self.assertIn('anyhow = "1"', cargo)
            android = json.loads((root / "apps/android/package.json").read_text(encoding="utf-8"))
            self.assertEqual(android["version"], "2026.12.2")
            changelog = (root / "CHANGELOG.md").read_text(encoding="utf-8")
            self.assertIn("## Unreleased\n\n## 2026.12.2 - 2026-12-26\n\n### Added\n\n- Offline Bot template sharing.", changelog)

            with self.assertRaisesRegex(release_prep.PrepError, "Cargo.lock"):
                release_prep.run_check(
                    root=root, expected_version="2026.12.2", skip_git=True
                )
            (root / "Cargo.lock").write_text(
                SAMPLE_CARGO_LOCK.replace("2026.12.1", "2026.12.2"),
                encoding="utf-8",
            )
            ok, warnings = release_prep.run_check(
                root=root, expected_version="2026.12.2", skip_git=True
            )
            self.assertEqual(warnings, [])
            self.assertTrue(any("version (2026.12.2)" in line for line in ok))
            self.assertTrue(any("Cargo.lock: neha 2026.12.2" in line for line in ok))

    def test_cut_rejects_invalid_calendar_dates_and_is_atomic_on_error(self) -> None:
        for bad_date in ("2026-02-30", "2026-13-45", "2026-2-5"):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_fixture(root, version="2026.12.1")
                before_cargo = (root / "Cargo.toml").read_text(encoding="utf-8")
                before_android = (root / "apps/android/package.json").read_text(encoding="utf-8")
                before_changelog = (root / "CHANGELOG.md").read_text(encoding="utf-8")
                with self.assertRaisesRegex(release_prep.PrepError, "date"):
                    release_prep.run_cut(root, "2026.12.2", bad_date)
                self.assertEqual((root / "Cargo.toml").read_text(encoding="utf-8"), before_cargo)
                self.assertEqual(
                    (root / "apps/android/package.json").read_text(encoding="utf-8"),
                    before_android,
                )
                self.assertEqual(
                    (root / "CHANGELOG.md").read_text(encoding="utf-8"),
                    before_changelog,
                )

        # A CHANGELOG.md failure (missing Unreleased or empty bullets) leaves
        # Cargo.toml and apps/android/package.json completely untouched.
        for bad_changelog, pattern in (
            ("# Changelog\n\n## 2026.12.0 - 2026-12-01\n\n- Old\n", "missing `## Unreleased`"),
            ("# Changelog\n\n## Unreleased\n\n## 2026.12.0 - 2026-12-01\n\n- Old\n", "no entries"),
        ):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_fixture(root, version="2026.12.1")
                (root / "CHANGELOG.md").write_text(bad_changelog, encoding="utf-8")
                before_cargo = (root / "Cargo.toml").read_text(encoding="utf-8")
                before_android = (root / "apps/android/package.json").read_text(encoding="utf-8")
                with self.assertRaisesRegex(release_prep.PrepError, pattern):
                    release_prep.run_cut(root, "2026.12.2", "2026-12-26")
                self.assertEqual((root / "Cargo.toml").read_text(encoding="utf-8"), before_cargo)
                self.assertEqual(
                    (root / "apps/android/package.json").read_text(encoding="utf-8"),
                    before_android,
                )
                self.assertEqual(
                    (root / "CHANGELOG.md").read_text(encoding="utf-8"),
                    bad_changelog,
                )

    def test_check_fails_when_cargo_lock_version_is_stale(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.2", lock_version="2026.12.1")
            with self.assertRaisesRegex(
                release_prep.PrepError,
                "cargo metadata --format-version 1 > /dev/null",
            ):
                release_prep.run_check(root=root, skip_git=True)

    def test_online_check_verifies_secrets_ci_and_release_state(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_run = make_online_runner(root)

            ok, warnings = release_prep.run_check(root=root, online=True, runner=fake_run)
            self.assertTrue(any("GitHub secrets" in line for line in ok))
            self.assertTrue(any("GitHub main" in line for line in ok))
            self.assertTrue(any("GitHub tag" in line for line in ok))
            self.assertTrue(any("GitHub CI" in line for line in ok))
            self.assertEqual(len(warnings), 1)
            self.assertIn("optional Desktop signing", warnings[0])

    def test_online_check_rejects_head_ahead_or_diverged_from_remote_main(self) -> None:
        for status in ("ahead", "diverged"):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_fixture(root)
                fake_run = make_online_runner(root, compare_status=status)
                with self.assertRaisesRegex(release_prep.PrepError, "not on remote main"):
                    release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

    def test_online_check_accepts_matching_release_branch_and_rejects_mismatched_branch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.3")
            fake_run = make_online_runner(
                root,
                branch="release/2026.12.3",
                compare_status="diverged",
                release_branch_compare_status="identical",
            )
            ok, _warnings = release_prep.run_check(root=root, online=True, runner=fake_run)
            self.assertTrue(any("git: clean 'release/2026.12.3'" in line for line in ok))
            self.assertTrue(any("GitHub release/2026.12.3" in line for line in ok))
            self.assertTrue(any("GitHub CI (release/2026.12.3)" in line for line in ok))

        # Beta version 2026.12.3-beta.1 maps to release/2026.12.3.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.3-beta.1")
            fake_run = make_online_runner(
                root,
                branch="release/2026.12.3",
                compare_status="diverged",
                release_branch_compare_status="identical",
            )
            ok, _warnings = release_prep.run_check(root=root, online=True, runner=fake_run)
            self.assertTrue(any("GitHub CI (release/2026.12.3)" in line for line in ok))

        # When a commit is on both main and release/2026.12.3, passing CI on the
        # release branch satisfies the gate even if main did not run CI on it.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.3")
            fake_run = make_online_runner(
                root,
                branch="release/2026.12.3",
                compare_status="behind",
                release_branch_compare_status="identical",
                ci_runs_by_branch={
                    "main": [],
                    "release/2026.12.3": [{"conclusion": "success", "event": "push"}],
                },
            )
            ok, _warnings = release_prep.run_check(root=root, online=True, runner=fake_run)
            self.assertTrue(any("GitHub CI (release/2026.12.3)" in line for line in ok))

        for bad_branch in ("release/2026.12.2", "release/2026.12.3/foo"):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_fixture(root, version="2026.12.3")
                fake_run = make_online_runner(root, branch=bad_branch)
                with self.assertRaisesRegex(
                    release_prep.PrepError,
                    "cut releases from 'main' or 'release/2026.12.3'",
                ):
                    release_prep.run_check(root=root, online=False, runner=fake_run)

        # Non-404 errors when inspecting the release branch fail closed.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.3")
            fake_run = make_online_runner(
                root,
                compare_status="diverged",
                release_branch_compare_error="HTTP 500: Internal Server Error",
            )
            with self.assertRaisesRegex(
                release_prep.PrepError,
                "could not inspect remote branch release/2026.12.3",
            ):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

        # Remote release branch existing with ahead/diverged status is rejected and reported.
        for rel_status in ("ahead", "diverged"):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_fixture(root, version="2026.12.3")
                fake_run = make_online_runner(
                    root,
                    compare_status="diverged",
                    release_branch_compare_status=rel_status,
                )
                with self.assertRaisesRegex(
                    release_prep.PrepError,
                    rf"release/2026\.12\.3 \(compare status: '{rel_status}'\)",
                ):
                    release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

        # Passing workflows cannot be mixed across branches: each matched branch
        # must pass both ci.yml and cross-platform.yml on its own.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.3")
            fake_run = make_online_runner(
                root,
                compare_status="behind",
                release_branch_compare_status="identical",
                ci_runs_by_branch_workflow={
                    ("main", "ci.yml"): [],
                    ("main", "cross-platform.yml"): [{"conclusion": "success", "event": "push"}],
                    ("release/2026.12.3", "ci.yml"): [{"conclusion": "success", "event": "push"}],
                    ("release/2026.12.3", "cross-platform.yml"): [],
                },
            )
            with self.assertRaisesRegex(
                release_prep.PrepError,
                r"main missing ci\.yml; release/2026\.12\.3 missing cross-platform\.yml",
            ):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

    def test_online_check_rejects_existing_remote_tag_and_unexpected_tag_errors(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_run = make_online_runner(root, remote_tag_exists=True)
            with self.assertRaisesRegex(release_prep.PrepError, "already exists remotely"):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_run = make_online_runner(root, remote_tag_error="HTTP 403: Forbidden")
            with self.assertRaisesRegex(release_prep.PrepError, "could not inspect remote tag"):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

    def test_online_check_escalates_missing_desktop_signing_when_required_by_vars(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_run = make_online_runner(root, variables={"REQUIRE_WIN_SIGNING": "TRUE"})
            with self.assertRaisesRegex(release_prep.PrepError, "REQUIRE_WIN_SIGNING=true"):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_run = make_online_runner(
                root,
                secrets=(*release_prep.REQUIRED_ONLINE_SECRETS, "CSC_LINK", "CSC_KEY_PASSWORD"),
                variables={"REQUIRE_MAC_SIGNING": "true"},
            )
            with self.assertRaisesRegex(release_prep.PrepError, "REQUIRE_MAC_SIGNING=true"):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

        # When both variables are true and all corresponding secrets exist, check succeeds cleanly.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_run = make_online_runner(
                root,
                secrets=(
                    *release_prep.REQUIRED_ONLINE_SECRETS,
                    *release_prep.OPTIONAL_DESKTOP_SECRETS,
                ),
                variables={"REQUIRE_WIN_SIGNING": "true", "REQUIRE_MAC_SIGNING": "true"},
            )
            _, warnings = release_prep.run_check(
                root=root, skip_git=True, online=True, runner=fake_run
            )
            self.assertEqual(warnings, [])

    def test_online_check_rejects_schedule_and_pull_request_runs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_run = make_online_runner(
                root,
                head_sha="b" * 40,
                ci_runs=[
                    {"conclusion": "success", "event": "schedule"},
                    {"conclusion": "success", "event": "pull_request"},
                ],
            )

            with self.assertRaisesRegex(release_prep.PrepError, "no passing main push/dispatch ci.yml"):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

    def test_online_check_fails_on_unexpected_gh_release_view_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_run = make_online_runner(
                root,
                head_sha="c" * 40,
                release_view=subprocess.CompletedProcess(
                    ["gh", "release", "view"], 1, "", "HTTP 401: Bad credentials"
                ),
            )

            with self.assertRaisesRegex(release_prep.PrepError, "Bad credentials"):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

    def test_online_check_rejects_half_configured_desktop_signing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)

            def fake_run(
                cmd: list[str], *, cwd: Path = root, check: bool = True
            ) -> subprocess.CompletedProcess[str]:
                if cmd[:3] == ["gh", "secret", "list"]:
                    names = [*release_prep.REQUIRED_ONLINE_SECRETS, "WIN_CSC_LINK"]
                    payload = [{"name": name} for name in names]
                    return subprocess.CompletedProcess(cmd, 0, json.dumps(payload), "")
                raise AssertionError(f"unexpected command: {cmd}")

            with self.assertRaisesRegex(release_prep.PrepError, "half-configured Windows signing"):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)

    def test_stable_changelog_does_not_match_beta_heading(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.1")
            (root / "CHANGELOG.md").write_text(
                "# Changelog\n\n## Unreleased\n\n- Stable polish.\n\n## 2026.12.1-beta.1 - 2026-12-20\n\n- Beta item.\n",
                encoding="utf-8",
            )
            changed = release_prep.cut_changelog(
                root / "CHANGELOG.md", "2026.12.1", "2026-12-26"
            )
            self.assertTrue(changed)
            text = (root / "CHANGELOG.md").read_text(encoding="utf-8")
            self.assertIn("## 2026.12.1 - 2026-12-26\n\n- Stable polish.", text)
            self.assertIn("## 2026.12.1-beta.1 - 2026-12-20", text)

            # Without `## 2026.12.1` and with empty Unreleased, a Beta heading alone must not pass check.
            (root / "CHANGELOG.md").write_text(
                "# Changelog\n\n## Unreleased\n\n## 2026.12.1-beta.1 - 2026-12-20\n\n- Beta item.\n",
                encoding="utf-8",
            )
            with self.assertRaisesRegex(release_prep.PrepError, "release note entries"):
                release_prep.check_changelog_notes(root / "CHANGELOG.md", "2026.12.1")

    def test_render_release_notes_bilingual_anchors_beta_warning_and_compare_link(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.3")
            (root / "CHANGELOG.md").write_text(
                "# Changelog\n\n## Unreleased\n\n## 2026.12.3 - 2026-12-29\n\n"
                "Short English summary.\n\n### Highlights\n\n- **Feature**: plain English.\n",
                encoding="utf-8",
            )
            (root / "CHANGELOG.zh-CN.md").write_text(
                "# 更新日志\n\n## Unreleased\n\n## 2026.12.3 - 2026-12-29\n\n"
                "一句话中文摘要。\n\n### 重点更新\n\n- **功能**：中文说明。\n",
                encoding="utf-8",
            )
            rendered = release_prep.render_release_notes(
                root, "2026.12.3", previous_tag="v2026.12.2"
            )
            self.assertIn("[中文](#cn-v2026.12.3) | [English](#en-v2026.12.3)", rendered)
            self.assertIn('<a id="cn-v2026.12.3"></a>\n\n一句话中文摘要。', rendered)
            self.assertIn('<a id="en-v2026.12.3"></a>\n\nShort English summary.', rendered)
            self.assertIn(
                "**Full Changelog**: https://github.com/suraciii/neha/compare/v2026.12.2...v2026.12.3",
                rendered,
            )
            self.assertNotIn("neha deployment backup", rendered)

            # Heading-first sections keep native Markdown headings (preserving `&`
            # and inline code without raw HTML wrapping), and Beta versions
            # automatically prepend the backup warning.
            (root / "CHANGELOG.md").write_text(
                "# Changelog\n\n## Unreleased\n\n## 2026.12.4-beta.1 - 2026-12-30\n\n"
                "### Fixes & Improvements (`neha-relay`)\n\n- **Preview**: beta change.\n",
                encoding="utf-8",
            )
            (root / "CHANGELOG.zh-CN.md").write_text(
                "# 更新日志\n\n## Unreleased\n\n## 2026.12.4-beta.1 - 2026-12-30\n\n"
                "### 主要优化与修复（`neha-relay`）\n\n- **预览**：Beta 更新。\n",
                encoding="utf-8",
            )
            beta_rendered = release_prep.render_release_notes(
                root, "2026.12.4-beta.1", previous_tag="v2026.12.3"
            )
            self.assertTrue(beta_rendered.startswith("> [!WARNING]"))
            self.assertIn("neha deployment backup --data <NEHA_HOME>", beta_rendered)
            self.assertIn(
                '<a id="cn-v2026.12.4-beta.1"></a>\n\n### 主要优化与修复（`neha-relay`）',
                beta_rendered,
            )
            self.assertIn(
                '<a id="en-v2026.12.4-beta.1"></a>\n\n### Fixes & Improvements (`neha-relay`)',
                beta_rendered,
            )
            self.assertIn("\n\n---\n\n<a id=\"en-v2026.12.4-beta.1\"></a>", beta_rendered)

            # Missing Chinese version section fails closed when CHANGELOG.zh-CN.md exists.
            (root / "CHANGELOG.zh-CN.md").write_text(
                "# 更新日志\n\n## Unreleased\n\n- 尚未切版。\n",
                encoding="utf-8",
            )
            with self.assertRaisesRegex(
                release_prep.PrepError,
                r"CHANGELOG\.zh-CN\.md: missing release note entries under `## 2026\.12\.4-beta\.1`",
            ):
                release_prep.render_release_notes(root, "2026.12.4-beta.1")

    def test_select_previous_tag_picks_newest_strictly_older_tag(self) -> None:
        tags = [
            "nightly-20261228",
            "v2026.12.1",
            "v2026.12.2-beta.1",
            "v2026.12.2",
            "v2026.12.3-beta.1",
            "v2026.12.3",
            "v2026.12.4",
        ]
        self.assertEqual(
            release_prep.select_previous_tag(tags, "2026.12.3", include_prerelease=False),
            "v2026.12.2",
        )
        self.assertEqual(
            release_prep.select_previous_tag(tags, "2026.12.3-beta.1", include_prerelease=True),
            "v2026.12.2",
        )
        self.assertEqual(
            release_prep.select_previous_tag(tags, "2026.12.3", include_prerelease=True),
            "v2026.12.3-beta.1",
        )
        self.assertEqual(
            release_prep.select_previous_tag(tags, "2026.12.1", include_prerelease=False),
            "",
        )
        self.assertEqual(
            release_prep.select_previous_tag([], "2026.12.1", include_prerelease=True),
            "",
        )

    def test_cut_updates_bilingual_changelogs_atomically(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.2")
            (root / "CHANGELOG.md").write_text(
                "# Changelog\n\n## Unreleased\n\n- English note.\n",
                encoding="utf-8",
            )
            (root / "CHANGELOG.zh-CN.md").write_text(
                "# 更新日志\n\n## Unreleased\n",
                encoding="utf-8",
            )
            # Empty Chinese Unreleased fails before touching Cargo.toml or CHANGELOG.md.
            before_cargo = (root / "Cargo.toml").read_text(encoding="utf-8")
            before_en = (root / "CHANGELOG.md").read_text(encoding="utf-8")
            with self.assertRaisesRegex(release_prep.PrepError, "no entries"):
                release_prep.run_cut(root, "2026.12.3", "2026-12-29")
            self.assertEqual((root / "Cargo.toml").read_text(encoding="utf-8"), before_cargo)
            self.assertEqual((root / "CHANGELOG.md").read_text(encoding="utf-8"), before_en)

            (root / "CHANGELOG.zh-CN.md").write_text(
                "# 更新日志\n\n## Unreleased\n\n- 中文说明。\n",
                encoding="utf-8",
            )
            self.assertTrue(release_prep.run_cut(root, "2026.12.3", "2026-12-29"))
            self.assertIn("## 2026.12.3 - 2026-12-29\n\n- English note.", (root / "CHANGELOG.md").read_text(encoding="utf-8"))
            self.assertIn("## 2026.12.3 - 2026-12-29\n\n- 中文说明。", (root / "CHANGELOG.zh-CN.md").read_text(encoding="utf-8"))

    def test_online_check_rejects_uncut_changelog(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root, version="2026.12.4")
            (root / "CHANGELOG.md").write_text(
                "# Changelog\n\n## Unreleased\n\n- Draft note not cut yet.\n",
                encoding="utf-8",
            )
            fake_run = make_online_runner(root)
            with self.assertRaisesRegex(
                release_prep.PrepError,
                r"missing release note entries under `## 2026\.12\.4`",
            ):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)


if __name__ == "__main__":
    unittest.main()
