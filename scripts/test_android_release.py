#!/usr/bin/env python3
"""Tests for the authoritative Android release contract.

Run with: python3 scripts/test_android_release.py
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import android_release as release

SCRIPT = Path(__file__).resolve().with_name("android_release.py")


class VersionTests(unittest.TestCase):
    def test_formula(self) -> None:
        self.assertEqual(release.version_code("2026.12.0"), 261_200_099)
        self.assertEqual(release.version_code("2026.12.0-beta.1"), 261_200_001)
        self.assertEqual(release.version_code("2026.12.0-beta.98"), 261_200_098)
        self.assertEqual(release.version_code("2026.12.1"), 261_200_199)
        self.assertEqual(release.version_code("2026.1.0"), 260_100_099)
        self.assertEqual(release.version_code("2027.1.0-beta.2"), 270_100_002)

    def test_formula_is_strictly_increasing_at_component_boundaries(self) -> None:
        self.assertLess(
            release.version_code("2026.12.0-beta.98"),
            release.version_code("2026.12.0"),
        )
        self.assertLess(
            release.version_code("2026.12.999"), release.version_code("2027.1.1")
        )
        self.assertLess(
            release.version_code("2026.1.999"), release.version_code("2026.2.1")
        )
        self.assertEqual(release.version_code("2214.12.999"), 2_141_299_999)
        self.assertLessEqual(release.version_code("2214.12.999"), release.MAX_VERSION_CODE)

    def test_calver_ranges_are_enforced(self) -> None:
        for value in (
            "2215.1.1",
            "2026.13.1",
            "2025.12.1",
            "2026.0.1",
            "2026.12.1000",
            "2026.12.0-beta.0",
            "2026.12.0-beta.99",
        ):
            with self.subTest(value=value), self.assertRaises(release.ReleaseError):
                release.version_code(value)

    def test_illegal_versions_are_rejected(self) -> None:
        for value in (
            "",
            "v2026.12.1",
            "2026.12",
            "2026.12.1.1",
            "2026.12.1-rc1",
            "2026.12.1-beta",
            "2026.12.1-beta.0",
            "2026.12.1-beta.01",
            "2026.12.1-beta.1.2",
            "2026.12.1-Beta.1",
            "2026.12.1+build",
            "02026.12.1",
            "2026.01.1",
            "2026.12.01",
            "２０２６.12.1",
            "2026.12.1\n",
            "0.0.0",
            "0.1.0",
        ):
            with self.subTest(value=value), self.assertRaises(release.ReleaseError):
                release.version_code(value)

    def test_tag_must_match_workspace_version(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            cargo = Path(directory) / "Cargo.toml"
            cargo.write_text(
                '[workspace.package]\nversion = "2026.12.1"\n', encoding="utf-8"
            )
            self.assertEqual(
                release.validate_release("v2026.12.1", cargo),
                ("2026.12.1", 261_200_199),
            )
            for tag in (
                "2026.12.1",
                "v2026.12.2",
                "v2026.12.1-rc1",
                "v2026.12.1-beta.1",
                "v02026.12.1",
                "v2025.12.1",
            ):
                with self.subTest(tag=tag), self.assertRaises(release.ReleaseError):
                    release.validate_release(tag, cargo)
            cargo.write_text(
                '[workspace.package]\nversion = "2026.12.0-beta.1"\n',
                encoding="utf-8",
            )
            self.assertEqual(
                release.validate_release("v2026.12.0-beta.1", cargo),
                ("2026.12.0-beta.1", 261_200_001),
            )
            with self.assertRaises(release.ReleaseError):
                release.validate_release("v2026.12.0", cargo)

    def test_workspace_version_must_be_calver(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            cargo = Path(directory) / "Cargo.toml"
            for value in (
                "0.1.0",
                "2025.12.1",
                "2026.13.1",
                "2026.12.0-beta.0",
                "2026.12.0-beta.99",
            ):
                cargo.write_text(
                    f'[workspace.package]\nversion = "{value}"\n', encoding="utf-8"
                )
                with self.subTest(value=value), self.assertRaises(release.ReleaseError):
                    release.workspace_version(cargo)


class NightlyTests(unittest.TestCase):
    def test_reads_the_run_number_and_short_sha(self) -> None:
        self.assertEqual(
            release.nightly_version("412", "fe3c569a1b2c3d4e5f6a7b8c9d0e1f2"),
            ("0.0.412-ci.gfe3c569", 412),
        )
        self.assertEqual(
            release.nightly_version("1", "0123456"), ("0.0.1-ci.g0123456", 1)
        )
        self.assertEqual(
            release.nightly_version("65535", "abcdef0123456789"),
            ("0.0.65535-ci.gabcdef0", 65535),
        )

    def test_reads_the_environment_when_arguments_are_omitted(self) -> None:
        environment = {
            "GITHUB_RUN_NUMBER": "42",
            "GITHUB_SHA": "deadbeefcafebabe",
        }
        with mock.patch.dict(os.environ, environment, clear=False):
            self.assertEqual(
                release.nightly_version(), ("0.0.42-ci.gdeadbee", 42)
            )

    def test_without_ci_falls_back_to_a_local_test_build(self) -> None:
        with mock.patch.dict(
            os.environ, {"GITHUB_RUN_NUMBER": "", "GITHUB_SHA": ""}, clear=False
        ):
            self.assertEqual(release.nightly_version(), ("0.0.0-ci.local", 1))

    def test_rejects_invalid_run_numbers_and_shas(self) -> None:
        for run_number in ("0", "65536", "-1", "01", "4 2", "abc"):
            with self.subTest(run_number=run_number), self.assertRaises(
                release.ReleaseError
            ):
                release.nightly_version(run_number, "fe3c569a1b2c3d4e")
        for sha in ("", "abc", "zzzzzzz", "fe3c56"):
            with self.subTest(sha=sha), self.assertRaises(release.ReleaseError):
                release.nightly_version("42", sha)


class LatestTests(unittest.TestCase):
    def test_prerelease_ordering_is_strict_semver(self) -> None:
        ordered = (
            "2026.12.0-beta.1",
            "2026.12.0-beta.2",
            "2026.12.0-beta.98",
            "2026.12.0",
            "2026.12.1-beta.1",
            "2026.12.1",
            "2027.1.0-beta.1",
            "2027.1.0",
        )
        keys = [release.version_key(value) for value in ordered]
        self.assertEqual(keys, sorted(keys))
        self.assertTrue(release.is_prerelease("2026.12.0-beta.1"))
        self.assertFalse(release.is_prerelease("2026.12.0"))

    def test_a_first_or_newer_release_is_latest(self) -> None:
        self.assertTrue(release.is_newest("2026.12.1", []))
        self.assertTrue(release.is_newest("2026.12.2", ["v2026.12.1"]))
        self.assertTrue(release.is_newest("2027.1.1", ["v2026.12.2"]))
        self.assertTrue(release.is_newest("2027.2.1", ["v2026.12.999", "v2027.1.1"]))

    def test_a_maintenance_patch_does_not_go_backwards(self) -> None:
        self.assertFalse(release.is_newest("2026.12.1", ["v2026.12.1"]))
        self.assertFalse(release.is_newest("2026.11.2", ["v2026.12.1"]))
        self.assertFalse(release.is_newest("2026.12.5", ["v2027.1.1"]))
        self.assertFalse(
            release.is_newest("2026.12.2", ["v2026.12.3", "v2026.12.1"])
        )

    def test_ignores_tags_that_are_not_stable_versions(self) -> None:
        self.assertTrue(
            release.is_newest("2026.12.1", ["nightly", "v2026.12.1-rc1", ""])
        )
        self.assertFalse(release.is_newest("2026.12.1", ["v2026.12.1"]))

    def test_ignores_prerelease_and_non_calver_tags(self) -> None:
        for tag in (
            "v2027.1.1-rc1",
            "v2026.12.0-beta.1",
            "v2027.99.0",
            "v0.1.0",
            "v2026.13.1",
            "v2215.1.1",
            "v02026.12.1",
        ):
            with self.subTest(tag=tag):
                self.assertTrue(release.is_newest("2026.12.1", [tag]))

    def test_include_prerelease_lets_a_beta_hold_the_beta_tag(self) -> None:
        # A Stable must not move :beta back below an existing newer Beta.
        self.assertTrue(
            release.is_newest("2027.1.0", ["v2026.12.0", "v2026.12.0-beta.9"])
        )
        self.assertFalse(
            release.is_newest(
                "2026.12.0",
                ["v2026.12.0-beta.1", "v2027.1.0-beta.1"],
                include_prerelease=True,
            )
        )
        self.assertTrue(
            release.is_newest(
                "2027.1.0",
                ["v2026.12.0", "v2026.12.0-beta.1"],
                include_prerelease=True,
            )
        )
        # A Beta itself is newest only when no later Stable or Beta exists.
        self.assertTrue(
            release.is_newest(
                "2026.12.0-beta.2", ["v2026.12.0-beta.1"], include_prerelease=True
            )
        )
        self.assertFalse(
            release.is_newest(
                "2026.12.0-beta.2",
                ["v2026.12.0-beta.3", "v2026.12.0"],
                include_prerelease=True,
            )
        )

    def test_a_maintenance_release_published_late_is_not_latest(self) -> None:
        # 2026.11.2 may be published after 2026.12.1; the published tag alone
        # decides latest, so the maintenance patch must not take the badge.
        self.assertFalse(release.is_newest("2026.11.2", ["v2026.12.1"]))
        self.assertTrue(release.is_newest("2027.1.1", ["v2026.12.1"]))


class ManifestTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.apk = self.root / "app-release.apk"
        self.bytes = b"Neha release fixture\n" * 128
        self.apk.write_bytes(self.bytes)
        self.manifest = release.build_manifest("2026.12.0", 24, self.apk)

    def assert_invalid(self, **changes: object) -> None:
        manifest = dict(self.manifest)
        manifest.update(changes)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(manifest, self.apk)

    def test_generated_fields_come_from_the_contract_and_apk(self) -> None:
        self.assertEqual(
            self.manifest,
            {
                "version": "2026.12.0",
                "versionCode": 261_200_099,
                "minSdk": 24,
                "apk": "Neha-2026.12.0-release.apk",
                "size": len(self.bytes),
                "sha256": hashlib.sha256(self.bytes).hexdigest(),
            },
        )
        release.validate_manifest(
            self.manifest, self.apk, version="2026.12.0", min_sdk=24
        )

    def test_cross_runtime_manifest_golden_matches_the_generated_contract(self) -> None:
        fixture = (
            Path(__file__).resolve().parent.parent
            / "crates"
            / "neha"
            / "fixtures"
            / "cross-runtime-parity.json"
        )
        payloads = json.loads(fixture.read_text(encoding="utf-8"))["json_payloads"]
        golden = json.loads(payloads["update_manifest"])
        generated = release.build_manifest("2026.12.0", 24, self.apk)
        self.assertEqual(golden, generated)

    def test_a_beta_manifest_names_its_beta_apk(self) -> None:
        beta = release.build_manifest("2026.12.0-beta.2", 24, self.apk)
        self.assertEqual(beta["version"], "2026.12.0-beta.2")
        self.assertEqual(beta["versionCode"], 261_200_002)
        self.assertEqual(beta["apk"], "Neha-2026.12.0-beta.2-release.apk")
        release.validate_manifest(beta, self.apk, version="2026.12.0-beta.2")
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(beta, self.apk, version="2026.12.0")
        invalid = dict(beta, apk="Neha-2026.12.0-release.apk")
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(invalid, self.apk)

    def test_manifest_has_exact_fields_and_no_url(self) -> None:
        self.assert_invalid(url="https://example.invalid/Neha-2026.12.1-release.apk")
        missing = dict(self.manifest)
        del missing["minSdk"]
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(missing, self.apk)

    def test_apk_filename_whitelist_and_embedded_version(self) -> None:
        for name in (
            "../Neha-2026.12.1-release.apk",
            "https://example.invalid/Neha-2026.12.1-release.apk",
            "Neha-2026.12.1-debug.apk",
            "Neha-2026.12.2-release.apk",
            "Neha-2026.12.1-release.APK",
            "Neha-2026.12.1-release.apk?download=1",
            "neha-2026.12.1-release.apk",
            "Neha-02026.12.1-release.apk",
            "Neha-2026.012.1-release.apk",
            "Neha-2026.12.01-release.apk",
            "Neha-2026.12.0-beta.01-release.apk",
            "Neha-2026.12.0-beta.99-release.apk",
            "Neha-2026.12.0-beta-release.apk",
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
        for code in (0, -1, True, "261200099", 261_200_098, release.MAX_VERSION_CODE + 1):
            with self.subTest(code=code):
                self.assert_invalid(versionCode=code)
        for min_sdk in (0, -1, True, "24"):
            with self.subTest(min_sdk=min_sdk):
                self.assert_invalid(minSdk=min_sdk)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(
                dict(self.manifest, minSdk=23), self.apk, min_sdk=24
            )
        self.assert_invalid(version="2026.12.2")
        self.assert_invalid(version="2026.12.1-rc1")
        self.assert_invalid(version="2026.12.0-beta.0")
        self.assert_invalid(version="2025.12.1")

    def test_hash_covers_the_exact_apk_bytes(self) -> None:
        changed = bytes([self.bytes[0] ^ 1]) + self.bytes[1:]
        self.apk.write_bytes(changed)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(self.manifest, self.apk)

    def test_empty_and_oversized_apks_are_rejected(self) -> None:
        self.apk.write_bytes(b"")
        with self.assertRaises(release.ReleaseError):
            release.build_manifest("2026.12.1", 24, self.apk)
        with self.apk.open("wb") as output:
            output.truncate(release.MAX_APK_BYTES + 1)
        with self.assertRaises(release.ReleaseError):
            release.build_manifest("2026.12.1", 24, self.apk)


class NightlyManifestTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.apk = self.root / "app-release.apk"
        self.bytes = b"Neha Nightly release fixture\n" * 64
        self.apk.write_bytes(self.bytes)
        self.version = "0.0.412-ci.gfe3c569"
        self.manifest = release.build_manifest(
            self.version, 24, self.apk, nightly=True
        )

    def assert_invalid(self, **changes: object) -> None:
        manifest = dict(self.manifest)
        manifest.update(changes)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(manifest, self.apk, nightly=True)

    def test_generated_fields_come_from_the_contract_and_apk(self) -> None:
        self.assertEqual(
            self.manifest,
            {
                "version": self.version,
                "versionCode": 412,
                "minSdk": 24,
                "apk": "Neha-0.0.412-ci.gfe3c569-release.apk",
                "size": len(self.bytes),
                "sha256": hashlib.sha256(self.bytes).hexdigest(),
            },
        )
        release.validate_manifest(
            self.manifest,
            self.apk,
            version=self.version,
            min_sdk=24,
            nightly=True,
        )
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(
                self.manifest, self.apk, version="0.0.413-ci.gfe3c569", nightly=True
            )
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(
                self.manifest, self.apk, min_sdk=26, nightly=True
            )

    def test_nightly_versions_are_strict(self) -> None:
        for version in (
            "",
            "0.0.0-ci.gfe3c569",
            "0.0.0412-ci.gfe3c569",
            "0.0.412-ci.gFE3C569",
            "0.0.412-ci.gfe3c56",
            "0.0.412-ci.gfe3c5690",
            "0.0.412-ci.local",
            "0.0.412",
            "0.1.412-ci.gfe3c569",
            "0.0.65536-ci.gfe3c569",
            "v0.0.412-ci.gfe3c569",
            "0.0.412-ci.gfe3c569\n",
            "2026.12.1",
        ):
            with self.subTest(version=version), self.assertRaises(
                release.ReleaseError
            ):
                release.build_manifest(version, 24, self.apk, nightly=True)
            with self.subTest(version=version):
                self.assert_invalid(version=version)

    def test_version_code_must_equal_the_nightly_run(self) -> None:
        for code in (0, 411, 413, 65535, 261_200_099, "412", True):
            with self.subTest(code=code):
                self.assert_invalid(versionCode=code)

    def test_apk_name_must_name_the_nightly_version(self) -> None:
        for name in (
            "Neha-0.0.413-ci.gfe3c569-release.apk",
            "Neha-0.0.412-ci.g0123456-release.apk",
            "Neha-0.0.412-ci.gfe3c569-debug.apk",
            "Neha-0.0.412-ci.gfe3c569.apk",
            "Neha-0.0.412-ci.gFE3C569-release.apk",
            "Neha-0.0.0412-ci.gfe3c569-release.apk",
            "../Neha-0.0.412-ci.gfe3c569-release.apk",
            "Neha-2026.12.1-release.apk",
        ):
            with self.subTest(name=name):
                self.assert_invalid(apk=name)

    def test_nightly_manifest_has_exact_fields_and_apk_digest(self) -> None:
        self.assert_invalid(url="https://dl.neha.bot/nightly/android-latest.json")
        missing = dict(self.manifest)
        del missing["minSdk"]
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(missing, self.apk, nightly=True)
        self.assert_invalid(size=len(self.bytes) + 1)
        self.assert_invalid(sha256="0" * 64)
        changed = bytes([self.bytes[0] ^ 1]) + self.bytes[1:]
        self.apk.write_bytes(changed)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(self.manifest, self.apk, nightly=True)

    def test_release_track_rejects_nightly_versions_and_manifests(self) -> None:
        with self.assertRaises(release.ReleaseError):
            release.build_manifest(self.version, 24, self.apk)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(self.manifest, self.apk)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(
                self.manifest, self.apk, version=self.version, min_sdk=24
            )
        release_manifest = release.build_manifest("2026.12.0", 24, self.apk)
        with self.assertRaises(release.ReleaseError):
            release.validate_manifest(release_manifest, self.apk, nightly=True)
        with self.assertRaises(release.ReleaseError):
            release.build_manifest("2026.12.0", 24, self.apk, nightly=True)


class BadgingTests(unittest.TestCase):
    def badging(
        self,
        *,
        version: str = "2026.12.0",
        code: int = 261_200_099,
        sdk: int = 24,
        sdk_line: str | None = "sdkVersion",
    ) -> Path:
        directory = tempfile.mkdtemp(prefix="neha-badging-")
        self.addCleanup(shutil.rmtree, directory, True)
        path = Path(directory) / "badging.txt"
        text = (
            "package: name='ai.neha.android' versionCode='"
            f"{code}' versionName='{version}' platformBuildVersionName='16'\n"
        )
        if sdk_line is not None:
            text += f"{sdk_line}:'{sdk}'\n"
        path.write_text(text + "targetSdkVersion:'36'\n", encoding="utf-8")
        return path

    def test_reads_and_accepts_the_release_identity_for_both_aapt2_spellings(
        self,
    ) -> None:
        for sdk_line in ("sdkVersion", "minSdkVersion"):
            with self.subTest(sdk_line=sdk_line):
                path = self.badging(sdk_line=sdk_line)
                self.assertEqual(
                    release.read_badging(path),
                    ("ai.neha.android", 261_200_099, "2026.12.0", 24),
                )
                release.validate_badging(path, version="2026.12.0", min_sdk=24)
                beta = self.badging(version="2026.12.0-beta.1", code=261_200_001)
                release.validate_badging(
                    beta, version="2026.12.0-beta.1", min_sdk=24
                )

    def test_rejects_badging_without_a_min_sdk_line(self) -> None:
        # targetSdkVersion is not the min-SDK contract.
        with self.assertRaises(release.ReleaseError):
            release.read_badging(self.badging(sdk_line=None))

    def test_checks_a_nightly_identity_when_given_explicitly(self) -> None:
        path = self.badging(version="0.0.412-ci.gfe3c569", code=412, sdk=24)
        release.validate_badging(
            path,
            version_name="0.0.412-ci.gfe3c569",
            version_code_value=412,
            min_sdk=24,
        )
        with self.assertRaises(release.ReleaseError):
            release.validate_badging(
                path, version_name="0.0.413-ci.gfe3c569", version_code_value=412
            )
        with self.assertRaises(release.ReleaseError):
            release.validate_badging(
                path, version_name="0.0.412-ci.gfe3c569", version_code_value=413
            )
        with self.assertRaises(release.ReleaseError):
            release.validate_badging(path, min_sdk=26)
        with self.assertRaises(release.ReleaseError):
            release.validate_badging(path, version_code_value=0)

    def test_rejects_a_wrong_package_version_or_min_sdk(self) -> None:
        with self.assertRaises(release.ReleaseError):
            release.validate_badging(self.badging(code=1), version="2026.12.1", min_sdk=24)
        with self.assertRaises(release.ReleaseError):
            release.validate_badging(self.badging(version="2026.12.2"), version="2026.12.1", min_sdk=24)
        with self.assertRaises(release.ReleaseError):
            release.validate_badging(self.badging(sdk=26), version="2026.12.1", min_sdk=24)


class CommandTests(unittest.TestCase):
    def run_command(
        self, *arguments: str, environment: dict[str, str] | None = None, stdin: str | None = None
    ) -> subprocess.CompletedProcess[str]:
        env = dict(os.environ)
        env.pop("GITHUB_RUN_NUMBER", None)
        env.pop("GITHUB_SHA", None)
        env.update(environment or {})
        return subprocess.run(
            [sys.executable, str(SCRIPT), *arguments],
            capture_output=True,
            text=True,
            check=False,
            env=env,
            input=stdin,
        )

    def test_version_and_manifest_entry_points(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cargo = root / "Cargo.toml"
            cargo.write_text('[workspace.package]\nversion = "2026.12.1"\n', encoding="utf-8")
            outputs = root / "github-output"
            result = self.run_command(
                "version",
                "--tag",
                "v2026.12.1",
                "--cargo",
                str(cargo),
                "--github-output",
                str(outputs),
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(
                json.loads(result.stdout),
                {
                    "version": "2026.12.1",
                    "versionCode": 261_200_199,
                    "prerelease": False,
                },
            )
            written_outputs = outputs.read_text(encoding="utf-8")
            self.assertIn("version_code=261200199\n", written_outputs)
            self.assertIn("prerelease=false\n", written_outputs)

            apk = root / "app-release.apk"
            apk.write_bytes(b"command fixture\n")
            manifest = root / "android-latest.json"
            result = self.run_command(
                "manifest",
                "--apk",
                str(apk),
                "--version",
                "2026.12.1",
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
                "2026.12.1",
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
                "2026.12.1",
                "--min-sdk",
                "24",
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("regenerate the manifest", result.stderr)

    def test_nightly_entry_point_writes_workflow_outputs(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            outputs = Path(directory) / "github-output"
            result = self.run_command(
                "nightly",
                "--github-output",
                str(outputs),
                environment={
                    "GITHUB_RUN_NUMBER": "412",
                    "GITHUB_SHA": "fe3c569a1b2c3d4e5f6a7b8c9d0e1f2",
                },
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(
                json.loads(result.stdout),
                {"version": "0.0.412-ci.gfe3c569", "versionCode": 412},
            )
            written = outputs.read_text(encoding="utf-8")
            self.assertIn("version=0.0.412-ci.gfe3c569\n", written)
            self.assertIn("version_code=412\n", written)

    def test_nightly_manifest_entry_points(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            apk = root / "Neha-0.0.412-ci.gfe3c569-release.apk"
            apk.write_bytes(b"nightly command fixture\n")
            manifest = root / "android-latest.json"
            result = self.run_command(
                "manifest",
                "--nightly",
                "--apk",
                str(apk),
                "--version",
                "0.0.412-ci.gfe3c569",
                "--min-sdk",
                "24",
                "--output",
                str(manifest),
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(
                json.loads(manifest.read_text(encoding="utf-8"))["versionCode"], 412
            )
            result = self.run_command(
                "check-manifest",
                "--nightly",
                "--manifest",
                str(manifest),
                "--apk",
                str(apk),
                "--version",
                "0.0.412-ci.gfe3c569",
                "--min-sdk",
                "24",
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            result = self.run_command(
                "check-manifest",
                "--manifest",
                str(manifest),
                "--apk",
                str(apk),
                "--version",
                "0.0.412-ci.gfe3c569",
                "--min-sdk",
                "24",
            )
            self.assertNotEqual(result.returncode, 0)
            result = self.run_command(
                "manifest",
                "--apk",
                str(apk),
                "--version",
                "0.0.412-ci.gfe3c569",
                "--min-sdk",
                "24",
                "--output",
                str(root / "release.json"),
            )
            self.assertNotEqual(result.returncode, 0)

    def test_nightly_entry_point_falls_back_without_ci(self) -> None:
        result = self.run_command("nightly")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(
            json.loads(result.stdout), {"version": "0.0.0-ci.local", "versionCode": 1}
        )

    def test_nightly_entry_point_rejects_a_run_number_above_the_limit(self) -> None:
        result = self.run_command(
            "nightly",
            environment={
                "GITHUB_RUN_NUMBER": "65536",
                "GITHUB_SHA": "fe3c569a1b2c3d4e",
            },
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("between 1 and 65535", result.stderr)

    def test_latest_entry_point_reads_published_tags_from_stdin(self) -> None:
        result = self.run_command(
            "latest", "--version", "2026.12.2", stdin="v2026.12.1\nv2026.11.9\n"
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(result.stdout.strip(), "true")

        result = self.run_command(
            "latest", "--version", "2026.12.1", stdin="v2026.12.2\n"
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(result.stdout.strip(), "false")

    def test_badging_entry_point(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            badging = Path(directory) / "badging.txt"
            badging.write_text(
                "package: name='ai.neha.android' versionCode='261200199' "
                "versionName='2026.12.1' platformBuildVersionName='16'\n"
                "sdkVersion:'24'\n",
                encoding="utf-8",
            )
            result = self.run_command(
                "check-badging",
                "--badging",
                str(badging),
                "--version",
                "2026.12.1",
                "--min-sdk",
                "24",
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

            beta_badging = Path(directory) / "beta-badging.txt"
            beta_badging.write_text(
                "package: name='ai.neha.android' versionCode='261200001' "
                "versionName='2026.12.0-beta.1' platformBuildVersionName='16'\n"
                "sdkVersion:'24'\n",
                encoding="utf-8",
            )
            result = self.run_command(
                "check-badging",
                "--badging",
                str(beta_badging),
                "--version",
                "2026.12.0-beta.1",
                "--min-sdk",
                "24",
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

            nightly_badging = Path(directory) / "nightly-badging.txt"
            nightly_badging.write_text(
                "package: name='ai.neha.android' versionCode='412' "
                "versionName='0.0.412-ci.gfe3c569' platformBuildVersionName='16'\n"
                "sdkVersion:'24'\n",
                encoding="utf-8",
            )
            result = self.run_command(
                "check-badging",
                "--badging",
                str(nightly_badging),
                "--version-name",
                "0.0.412-ci.gfe3c569",
                "--version-code",
                "412",
                "--min-sdk",
                "24",
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            result = self.run_command(
                "check-badging",
                "--badging",
                str(nightly_badging),
                "--version-name",
                "0.0.412-ci.gfe3c569",
                "--version-code",
                "0",
                "--min-sdk",
                "24",
            )
            self.assertNotEqual(result.returncode, 0)

    def test_release_apk_ships_arm64_only_while_debug_keeps_emulator_abi(self) -> None:
        gradle = (
            release.ROOT / "apps" / "android" / "android" / "app" / "build.gradle"
        ).read_text(encoding="utf-8")
        cleaned = "\n".join(line.split("//", 1)[0] for line in gradle.splitlines())

        def extract_block(text: str, header: str) -> str:
            start = text.index(f"{header} {{")
            depth = 0
            for index in range(start, len(text)):
                if text[index] == "{":
                    depth += 1
                elif text[index] == "}":
                    depth -= 1
                    if depth == 0:
                        return text[start : index + 1]
            raise AssertionError(f"unterminated block for {header}")

        def quoted_abis(ndk_block: str) -> list[str]:
            import re

            return re.findall(r"['\"]([a-zA-Z0-9_-]+)['\"]", ndk_block)

        default_config = extract_block(cleaned, "defaultConfig")
        build_types = extract_block(cleaned, "buildTypes")
        debug_ndk = extract_block(extract_block(build_types, "debug"), "ndk")
        release_ndk = extract_block(extract_block(build_types, "release"), "ndk")

        # Putting abiFilters in defaultConfig would merge x86_64 into release APKs.
        self.assertNotIn("abiFilters", default_config)
        self.assertEqual(quoted_abis(debug_ndk), ["arm64-v8a", "x86_64"])
        self.assertEqual(quoted_abis(release_ndk), ["arm64-v8a"])

    def test_self_check_entry_point(self) -> None:
        result = self.run_command("self-check")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("ok:", result.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
