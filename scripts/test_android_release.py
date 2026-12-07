#!/usr/bin/env python3
"""Tests for the authoritative Android release contract.

Run with: python3 scripts/test_android_release.py
"""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import android_release as release

SCRIPT = Path(__file__).resolve().with_name("android_release.py")


class VersionTests(unittest.TestCase):
    def test_formula(self) -> None:
        self.assertEqual(release.version_code("0.2.0"), 20000)
        self.assertEqual(release.version_code("0.2.1"), 20001)
        self.assertEqual(release.version_code("1.2.3"), 10020003)

    def test_formula_is_strict_at_the_minor_boundary(self) -> None:
        self.assertEqual(release.version_code("0.999.9999"), 9_999_999)
        self.assertLess(
            release.version_code("0.999.9999"), release.version_code("1.0.0")
        )
        with self.assertRaises(release.ReleaseError):
            release.version_code("0.1000.0")

    def test_illegal_versions_are_rejected(self) -> None:
        for value in (
            "",
            "v0.2.0",
            "0.2",
            "0.2.0-rc1",
            "0.2.0+build",
            "01.2.3",
            "0.02.3",
            "0.2.03",
            "１.2.3",
            "0.2.0\n",
        ):
            with self.subTest(value=value), self.assertRaises(release.ReleaseError):
                release.version_code(value)

    def test_ambiguous_or_overflowing_codes_are_rejected(self) -> None:
        for value in ("0.1000.0", "0.2.10000", "300.0.0"):
            with self.subTest(value=value), self.assertRaises(release.ReleaseError):
                release.validate_version_code(release.version_code(value), version=value)

    def test_tag_must_match_workspace_version(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            cargo = Path(directory) / "Cargo.toml"
            cargo.write_text(
                '[workspace.package]\nversion = "0.2.0"\n', encoding="utf-8"
            )
            self.assertEqual(release.validate_release("v0.2.0", cargo), ("0.2.0", 20000))
            for tag in ("0.2.0", "v0.2.1", "v0.2.0-rc1", "v01.2.0"):
                with self.subTest(tag=tag), self.assertRaises(release.ReleaseError):
                    release.validate_release(tag, cargo)

    def test_int32_boundary_versions(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            cargo = Path(directory) / "Cargo.toml"
            cargo.write_text(
                '[workspace.package]\nversion = "214.748.3647"\n', encoding="utf-8"
            )
            self.assertEqual(
                release.validate_release("v214.748.3647", cargo),
                ("214.748.3647", release.MAX_VERSION_CODE),
            )
            cargo.write_text(
                '[workspace.package]\nversion = "214.748.3648"\n', encoding="utf-8"
            )
            with self.assertRaises(release.ReleaseError):
                release.validate_release("v214.748.3648", cargo)

    def test_zero_code_is_not_a_release(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            cargo = Path(directory) / "Cargo.toml"
            cargo.write_text(
                '[workspace.package]\nversion = "0.0.0"\n', encoding="utf-8"
            )
            with self.assertRaises(release.ReleaseError):
                release.validate_release("v0.0.0", cargo)


class ManifestTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.apk = self.root / "app-release.apk"
        self.bytes = b"Neha release fixture\n" * 128
        self.apk.write_bytes(self.bytes)
        self.manifest = release.build_manifest("0.2.1", 24, self.apk)

    def assert_invalid(self, **changes: object) -> None:
        manifest = dict(self.manifest)
        manifest.update(changes)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(manifest, self.apk)

    def test_generated_fields_come_from_the_contract_and_apk(self) -> None:
        self.assertEqual(
            self.manifest,
            {
                "version": "0.2.1",
                "versionCode": 20001,
                "minSdk": 24,
                "apk": "Neha-0.2.1-release.apk",
                "size": len(self.bytes),
                "sha256": hashlib.sha256(self.bytes).hexdigest(),
            },
        )
        release.validate_manifest(
            self.manifest, self.apk, version="0.2.1", min_sdk=24
        )

    def test_manifest_has_exact_fields_and_no_url(self) -> None:
        self.assert_invalid(url="https://example.invalid/Neha-0.2.1-release.apk")
        missing = dict(self.manifest)
        del missing["minSdk"]
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(missing, self.apk)

    def test_apk_filename_whitelist_and_embedded_version(self) -> None:
        for name in (
            "../Neha-0.2.1-release.apk",
            "https://example.invalid/Neha-0.2.1-release.apk",
            "Neha-0.2.1-debug.apk",
            "Neha-0.2.2-release.apk",
            "Neha-0.2.1-release.APK",
            "Neha-0.2.1-release.apk?download=1",
            "neha-0.2.1-release.apk",
        ):
            with self.subTest(name=name):
                self.assert_invalid(apk=name)

    def test_size_contract(self) -> None:
        for size in (0, -1, release.MAX_APK_BYTES + 1, True, "10", len(self.bytes) + 1):
            with self.subTest(size=size):
                self.assert_invalid(size=size)

    def test_sha256_contract(self) -> None:
        for sha256 in (
            "0" * 64,
            "A" * 64,
            "g" * 64,
            "a" * 63,
            "a" * 65,
            None,
        ):
            with self.subTest(sha256=sha256):
                self.assert_invalid(sha256=sha256)

    def test_version_code_and_min_sdk_contract(self) -> None:
        for code in (0, -1, True, "20001", 20000, release.MAX_VERSION_CODE + 1):
            with self.subTest(code=code):
                self.assert_invalid(versionCode=code)
        for min_sdk in (0, -1, True, "24"):
            with self.subTest(min_sdk=min_sdk):
                self.assert_invalid(minSdk=min_sdk)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(
                dict(self.manifest, minSdk=23), self.apk, min_sdk=24
            )
        self.assert_invalid(version="0.2.2")
        self.assert_invalid(version="0.2.1-rc1")

    def test_hash_covers_the_exact_apk_bytes(self) -> None:
        changed = bytes([self.bytes[0] ^ 1]) + self.bytes[1:]
        self.apk.write_bytes(changed)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(self.manifest, self.apk)

    def test_empty_and_oversized_apks_are_rejected(self) -> None:
        self.apk.write_bytes(b"")
        with self.assertRaises(release.ReleaseError):
            release.build_manifest("0.2.1", 24, self.apk)
        with self.apk.open("wb") as output:
            output.truncate(release.MAX_APK_BYTES + 1)
        with self.assertRaises(release.ReleaseError):
            release.build_manifest("0.2.1", 24, self.apk)


class CommandTests(unittest.TestCase):
    def run_command(self, *arguments: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(SCRIPT), *arguments],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_version_and_manifest_entry_points(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cargo = root / "Cargo.toml"
            cargo.write_text('[workspace.package]\nversion = "0.2.1"\n', encoding="utf-8")
            outputs = root / "github-output"
            result = self.run_command(
                "version",
                "--tag",
                "v0.2.1",
                "--cargo",
                str(cargo),
                "--github-output",
                str(outputs),
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(json.loads(result.stdout), {"version": "0.2.1", "versionCode": 20001})
            self.assertIn("version_code=20001\n", outputs.read_text(encoding="utf-8"))

            apk = root / "app-release.apk"
            apk.write_bytes(b"command fixture\n")
            manifest = root / "android-latest.json"
            result = self.run_command(
                "manifest",
                "--apk",
                str(apk),
                "--version",
                "0.2.1",
                "--min-sdk",
                "24",
                "--output",
                str(manifest),
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            result = self.run_command(
                "check-manifest",
                "--manifest",
                str(manifest),
                "--apk",
                str(apk),
                "--version",
                "0.2.1",
                "--min-sdk",
                "24",
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

            document = json.loads(manifest.read_text(encoding="utf-8"))
            document["sha256"] = "0" * 64
            manifest.write_text(json.dumps(document), encoding="utf-8")
            result = self.run_command(
                "check-manifest",
                "--manifest",
                str(manifest),
                "--apk",
                str(apk),
                "--version",
                "0.2.1",
                "--min-sdk",
                "24",
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("regenerate the manifest", result.stderr)

    def test_self_check_entry_point(self) -> None:
        result = self.run_command("self-check")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("ok:", result.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
