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


def write_fixture(root: Path, *, pubkey_rs: str = VALID_PUBKEY_RS, version: str = "2026.12.1") -> None:
    (root / "Cargo.toml").write_text(
        SAMPLE_CARGO.replace("2026.12.1", version), encoding="utf-8"
    )
    android_pkg = root / "apps/android/package.json"
    android_pkg.parent.mkdir(parents=True, exist_ok=True)
    android_pkg.write_text(
        SAMPLE_ANDROID_PKG.replace("2026.12.1", version), encoding="utf-8"
    )
    manifest_rs = root / "crates/neha-crypto/src/release_manifest.rs"
    manifest_rs.parent.mkdir(parents=True, exist_ok=True)
    manifest_rs.write_text(pubkey_rs, encoding="utf-8")
    (root / "CHANGELOG.md").write_text(SAMPLE_CHANGELOG, encoding="utf-8")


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

            ok, warnings = release_prep.run_check(
                root=root, expected_version="2026.12.2", skip_git=True
            )
            self.assertEqual(warnings, [])
            self.assertTrue(any("version (2026.12.2)" in line for line in ok))

    def test_online_check_verifies_secrets_ci_and_release_state(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)

            def fake_run(
                cmd: list[str], *, cwd: Path = root, check: bool = True
            ) -> subprocess.CompletedProcess[str]:
                if cmd[:3] == ["git", "status", "--porcelain"]:
                    return subprocess.CompletedProcess(cmd, 0, "", "")
                if cmd[:3] == ["git", "rev-parse", "--abbrev-ref"]:
                    return subprocess.CompletedProcess(cmd, 0, "main\n", "")
                if cmd[:3] == ["git", "rev-parse", "HEAD"]:
                    return subprocess.CompletedProcess(cmd, 0, "a" * 40 + "\n", "")
                if cmd[:4] == ["git", "rev-parse", "--verify", "--quiet"]:
                    if cmd[4] == "origin/main":
                        return subprocess.CompletedProcess(cmd, 0, "a" * 40 + "\n", "")
                    return subprocess.CompletedProcess(cmd, 1, "", "")
                if cmd[:3] == ["gh", "secret", "list"]:
                    payload = [{"name": name} for name in release_prep.REQUIRED_ONLINE_SECRETS]
                    return subprocess.CompletedProcess(cmd, 0, json.dumps(payload), "")
                if cmd[:3] == ["gh", "run", "list"]:
                    return subprocess.CompletedProcess(
                        cmd, 0, json.dumps([{"conclusion": "success"}]), ""
                    )
                if cmd[:3] == ["gh", "release", "view"]:
                    return subprocess.CompletedProcess(cmd, 1, "", "release not found")
                raise AssertionError(f"unexpected command: {cmd}")

            ok, warnings = release_prep.run_check(root=root, online=True, runner=fake_run)
            self.assertTrue(any("GitHub secrets" in line for line in ok))
            self.assertTrue(any("GitHub CI" in line for line in ok))
            self.assertEqual(len(warnings), 1)
            self.assertIn("optional Desktop signing", warnings[0])

    def test_online_check_fails_when_ci_not_green(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)

            def fake_run(
                cmd: list[str], *, cwd: Path = root, check: bool = True
            ) -> subprocess.CompletedProcess[str]:
                if cmd[:3] == ["git", "rev-parse", "HEAD"]:
                    return subprocess.CompletedProcess(cmd, 0, "b" * 40 + "\n", "")
                if cmd[:3] == ["gh", "secret", "list"]:
                    payload = [{"name": name} for name in release_prep.REQUIRED_ONLINE_SECRETS]
                    return subprocess.CompletedProcess(cmd, 0, json.dumps(payload), "")
                if cmd[:3] == ["gh", "run", "list"]:
                    return subprocess.CompletedProcess(cmd, 0, json.dumps([]), "")
                raise AssertionError(f"unexpected command: {cmd}")

            with self.assertRaisesRegex(release_prep.PrepError, "no passing ci.yml"):
                release_prep.run_check(root=root, skip_git=True, online=True, runner=fake_run)


if __name__ == "__main__":
    unittest.main()
