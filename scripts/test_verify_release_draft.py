#!/usr/bin/env python3
"""Unit tests for scripts/verify_release_draft.py."""

from __future__ import annotations

import copy
import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import verify_release_draft as vrd

SCRIPT = SCRIPT_DIR / "verify_release_draft.py"


def build_fixture(
    version: str = "2026.12.5",
    *,
    prerelease: bool = False,
    build_id: str = "abc123456789",
    body: str | None = None,
) -> tuple[dict, dict]:
    """Build a valid draft release JSON and matching manifest JSON."""
    expected = sorted(vrd.expected_assets(version))
    assets = []
    sizes: dict[str, int] = {}
    digests: dict[str, str] = {}
    for index, name in enumerate(expected, start=1):
        size = 1000 + index
        sha = hashlib.sha256(f"{version}:{name}".encode("utf-8")).hexdigest()
        sizes[name] = size
        digests[name] = sha
        assets.append(
            {
                "name": name,
                "state": "uploaded",
                "size": size,
                "digest": f"sha256:{sha}",
            }
        )

    artifacts = {}
    for key, filename in vrd.required_manifest_artifacts(version).items():
        artifacts[key] = {
            "filename": filename,
            "size": sizes[filename],
            "sha256": digests[filename],
        }

    if body is None:
        body = (
            "## Beta preview\nRun `neha deployment backup` before upgrading.\n"
            if prerelease
            else "## Changes\n- Bug fixes.\n"
        )

    release = {
        "isDraft": True,
        "isPrerelease": prerelease,
        "body": body,
        "assets": assets,
    }
    manifest = {
        "version": version,
        "build_id": build_id,
        "artifacts": artifacts,
    }
    return release, manifest


class VerifyReleaseDraftTests(unittest.TestCase):
    def test_valid_stable_release_passes(self) -> None:
        release, manifest = build_fixture("2026.12.5", prerelease=False)
        summary = vrd.verify_draft_release(
            release,
            manifest,
            tag="v2026.12.5",
            version="2026.12.5",
            prerelease=False,
            build_id="abc123456789",
        )
        self.assertIn("23 assets", summary)
        self.assertIn("v2026.12.5", summary)

    def test_valid_beta_release_passes_and_requires_backup_warning(self) -> None:
        release, manifest = build_fixture("2026.12.5-beta.1", prerelease=True)
        vrd.verify_draft_release(
            release,
            manifest,
            tag="v2026.12.5-beta.1",
            version="2026.12.5-beta.1",
            prerelease=True,
            build_id="abc123456789",
        )

        no_backup = copy.deepcopy(release)
        no_backup["body"] = "## Beta\nNo backup command mentioned.\n"
        with self.assertRaisesRegex(ValueError, "neha deployment backup"):
            vrd.verify_draft_release(
                no_backup,
                manifest,
                tag="v2026.12.5-beta.1",
                version="2026.12.5-beta.1",
                prerelease=True,
                build_id="abc123456789",
            )

    def test_rejects_non_draft_or_prerelease_mismatch(self) -> None:
        release, manifest = build_fixture()
        for bad_draft in (False, "true", 1, None):
            published = copy.deepcopy(release)
            published["isDraft"] = bad_draft
            with self.assertRaisesRegex(ValueError, "not a draft"):
                vrd.verify_draft_release(
                    published,
                    manifest,
                    tag="v2026.12.5",
                    version="2026.12.5",
                    prerelease=False,
                    build_id="abc123456789",
                )

        wrong_pre = copy.deepcopy(release)
        wrong_pre["isPrerelease"] = True
        with self.assertRaisesRegex(ValueError, "isPrerelease"):
            vrd.verify_draft_release(
                wrong_pre,
                manifest,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

    def test_rejects_missing_unexpected_or_incomplete_assets(self) -> None:
        release, manifest = build_fixture()
        missing = copy.deepcopy(release)
        missing["assets"].pop()
        with self.assertRaisesRegex(ValueError, "missing="):
            vrd.verify_draft_release(
                missing,
                manifest,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

        extra = copy.deepcopy(release)
        extra["assets"].append({"name": "stray.txt", "state": "uploaded", "size": 10})
        with self.assertRaisesRegex(ValueError, "unexpected="):
            vrd.verify_draft_release(
                extra,
                manifest,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

        not_uploaded = copy.deepcopy(release)
        not_uploaded["assets"][0]["state"] = "starter"
        with self.assertRaisesRegex(ValueError, "not fully uploaded"):
            vrd.verify_draft_release(
                not_uploaded,
                manifest,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

        zero_size = copy.deepcopy(release)
        zero_size["assets"][0]["size"] = 0
        with self.assertRaisesRegex(ValueError, "not fully uploaded"):
            vrd.verify_draft_release(
                zero_size,
                manifest,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

    def test_rejects_manifest_identity_size_and_digest_mismatches(self) -> None:
        release, manifest = build_fixture()

        bad_build = copy.deepcopy(manifest)
        bad_build["build_id"] = "different-build"
        with self.assertRaisesRegex(ValueError, "identity mismatch"):
            vrd.verify_draft_release(
                release,
                bad_build,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

        missing_key = copy.deepcopy(manifest)
        del missing_key["artifacts"]["client/macos-arm64"]
        with self.assertRaisesRegex(ValueError, "missing the client/macos-arm64 artifact"):
            vrd.verify_draft_release(
                release,
                missing_key,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

        wrong_filename = copy.deepcopy(manifest)
        wrong_filename["artifacts"]["client/android"]["filename"] = "wrong.apk"
        with self.assertRaisesRegex(ValueError, "expected"):
            vrd.verify_draft_release(
                release,
                wrong_filename,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

        wrong_size = copy.deepcopy(manifest)
        wrong_size["artifacts"]["client/android"]["size"] += 1
        with self.assertRaisesRegex(ValueError, "size mismatch"):
            vrd.verify_draft_release(
                release,
                wrong_size,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

        bool_size = copy.deepcopy(manifest)
        bool_size["artifacts"]["client/android"]["size"] = True
        with self.assertRaisesRegex(ValueError, "size mismatch"):
            vrd.verify_draft_release(
                release,
                bool_size,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

        for bad_sha in (
            "0" * 64,
            "0x" + "a" * 62,
            "+1" + "a" * 62,
            "a" * 31 + "_" + "a" * 32,
            " " + "a" * 63,
        ):
            wrong_digest = copy.deepcopy(manifest)
            wrong_digest["artifacts"]["client/android"]["sha256"] = bad_sha
            bad_release = copy.deepcopy(release)
            for asset in bad_release["assets"]:
                if asset["name"] == "Neha-2026.12.5-release.apk" and bad_sha != "0" * 64:
                    asset["digest"] = f"sha256:{bad_sha}"
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                vrd.verify_draft_release(
                    bad_release,
                    wrong_digest,
                    tag="v2026.12.5",
                    version="2026.12.5",
                    prerelease=False,
                    build_id="abc123456789",
                )

        missing_digest = copy.deepcopy(release)
        for asset in missing_digest["assets"]:
            if asset["name"] == "Neha-2026.12.5-release.apk":
                del asset["digest"]
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            vrd.verify_draft_release(
                missing_digest,
                manifest,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

    def test_rejects_empty_release_notes(self) -> None:
        release, manifest = build_fixture(body="   \n")
        with self.assertRaisesRegex(ValueError, "no release notes"):
            vrd.verify_draft_release(
                release,
                manifest,
                tag="v2026.12.5",
                version="2026.12.5",
                prerelease=False,
                build_id="abc123456789",
            )

    def test_cli_round_trip(self) -> None:
        release, manifest = build_fixture("2026.12.5", prerelease=False)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            release_path = root / "release.json"
            manifest_path = root / "manifest.json"
            release_path.write_text(json.dumps(release), encoding="utf-8")
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")

            ok = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "--release-json",
                    str(release_path),
                    "--manifest",
                    str(manifest_path),
                    "--tag",
                    "v2026.12.5",
                    "--version",
                    "2026.12.5",
                    "--prerelease",
                    "false",
                    "--build-id",
                    "abc123456789",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(ok.returncode, 0, ok.stderr)
            self.assertIn("verified 23 assets", ok.stdout)

            bad = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "--release-json",
                    str(release_path),
                    "--manifest",
                    str(manifest_path),
                    "--tag",
                    "v2026.12.5",
                    "--version",
                    "2026.12.5",
                    "--prerelease",
                    "false",
                    "--build-id",
                    "wrong-build",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn("identity mismatch", bad.stderr)


if __name__ == "__main__":
    unittest.main()
