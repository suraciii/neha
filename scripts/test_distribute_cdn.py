#!/usr/bin/env python3
"""Unit tests for scripts/distribute_cdn.py."""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import distribute_cdn as cdn


def _write_complete_bundle(root: Path, version: str = "2026.12.4", build_id: str = "abcdef012345") -> None:
    payloads: dict[str, bytes] = {
        f"Neha-Setup-{version}.exe": b"win-setup-bytes",
        f"Neha-Setup-{version}.exe.blockmap": b"win-blockmap",
        "latest.yml": f"version: {version}\npath: Neha-Setup-{version}.exe\n".encode(),
        f"Neha-{version}-mac-arm64.dmg": b"mac-dmg-bytes",
        f"Neha-{version}-mac-arm64.zip": b"mac-zip-bytes",
        f"Neha-{version}-mac-arm64.zip.blockmap": b"mac-blockmap",
        "latest-mac.yml": f"version: '{version}'\npath: Neha-{version}-mac-arm64.zip\n".encode(),
        f"Neha-{version}-release.apk": b"android-apk-bytes",
        f"neha-v{version}-linux-x86_64.tar.gz": b"cli-linux-amd64",
        f"neha-v{version}-linux-aarch64.tar.gz": b"cli-linux-arm64",
        f"neha-v{version}-darwin-arm64.tar.gz": b"cli-darwin-arm64",
        f"neha-v{version}-windows-x86_64.tar.gz": b"cli-win-amd64",
        f"neha-relay-v{version}-linux-x86_64.tar.gz": b"relay-linux-amd64",
        f"neha-relay-v{version}-linux-aarch64.tar.gz": b"relay-linux-arm64",
    }
    for name, data in payloads.items():
        (root / name).write_bytes(data)

    for tarball in (
        f"neha-v{version}-linux-x86_64.tar.gz",
        f"neha-v{version}-linux-aarch64.tar.gz",
        f"neha-v{version}-darwin-arm64.tar.gz",
        f"neha-v{version}-windows-x86_64.tar.gz",
        f"neha-relay-v{version}-linux-x86_64.tar.gz",
        f"neha-relay-v{version}-linux-aarch64.tar.gz",
    ):
        digest = hashlib.sha256(payloads[tarball]).hexdigest()
        (root / f"{tarball}.sha256").write_text(f"{digest}  {tarball}\n", encoding="utf-8")

    apk_bytes = payloads[f"Neha-{version}-release.apk"]
    (root / "android-latest.json").write_text(
        json.dumps(
            {
                "version": version,
                "versionCode": 261200499,
                "minSdk": 24,
                "apk": f"Neha-{version}-release.apk",
                "size": len(apk_bytes),
                "sha256": hashlib.sha256(apk_bytes).hexdigest(),
            }
        ),
        encoding="utf-8",
    )

    artifacts = {}
    for key, filename in cdn.manifest_artifact_filenames(version).items():
        data = payloads[filename]
        artifacts[key] = {
            "sha256": hashlib.sha256(data).hexdigest(),
            "size": len(data),
        }
    (root / "manifest.json").write_text(
        json.dumps(
            {
                "version": version,
                "build_id": build_id,
                "published_at": "2026-12-30T10:00:00Z",
                "artifacts": artifacts,
            }
        ),
        encoding="utf-8",
    )
    (root / "manifest.json.sig").write_text("base64-signature-placeholder\n", encoding="utf-8")


class DistributeCdnTests(unittest.TestCase):
    def test_parse_base_url_normalizes_and_rejects_unsafe_values(self) -> None:
        self.assertEqual(
            cdn.parse_base_url(" https://dl.example.com/releases/// "),
            ("https://dl.example.com/releases", "releases/"),
        )
        self.assertEqual(
            cdn.parse_base_url("https://dl.example.com"),
            ("https://dl.example.com", ""),
        )
        for bad in (
            "",
            "http://dl.example.com/releases",
            "https://user:pass@dl.example.com/releases",
            "https://dl.example.com/releases?a=1",
            "https://dl.example.com/releases#frag",
            "https://dl.example.com/has space",
        ):
            with self.assertRaises(ValueError, msg=bad):
                cdn.parse_base_url(bad)

    def test_verify_bundle_accepts_valid_and_rejects_tampered_assets(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_complete_bundle(root)
            verified = cdn.verify_bundle(root, version="2026.12.4", build_id="abcdef012345")
            self.assertEqual(len(verified["files"]), 23)

            # Tamper with a signed manifest artifact
            (root / "Neha-2026.12.4-mac-arm64.dmg").write_bytes(b"tampered")
            with self.assertRaisesRegex(ValueError, "sha256 mismatch"):
                cdn.verify_bundle(root, version="2026.12.4", build_id="abcdef012345")

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_complete_bundle(root)
            # Tamper with a relay tarball checked by .sha256 sidecar
            (root / "neha-relay-v2026.12.4-linux-x86_64.tar.gz").write_bytes(b"tampered-relay")
            with self.assertRaisesRegex(ValueError, "sidecar sha256"):
                cdn.verify_bundle(root, version="2026.12.4", build_id="abcdef012345")

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_complete_bundle(root)
            with self.assertRaisesRegex(ValueError, "build_id mismatch"):
                cdn.verify_bundle(root, version="2026.12.4", build_id="000000000000")

    def test_upload_bundle_uploads_immutable_objects_before_mutable_pointers(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_complete_bundle(root)
            calls: list[tuple[str, str, bytes | None]] = []

            def fake_runner(cmd: list[str]) -> subprocess.CompletedProcess[str]:
                local_path = Path(cmd[5])
                dest = cmd[6]
                cc = cmd[cmd.index("--cache-control") + 1]
                body = local_path.read_bytes() if dest.endswith("stable.json") else None
                calls.append((dest, cc, body))
                return subprocess.CompletedProcess(cmd, 0, "", "")

            summary = cdn.upload_bundle(
                root,
                tag="v2026.12.4",
                version="2026.12.4",
                build_id="abcdef012345",
                base_url="https://dl.example.com/releases",
                bucket="neha-cdn",
                endpoint="https://example.r2.cloudflarestorage.com",
                repo="suraciii/neha",
                promote_stable=True,
                promote_beta=True,
                runner=fake_runner,
            )

            self.assertEqual(summary["immutable_count"], 27)  # 23 download/v... + 4 desktop/
            self.assertEqual(summary["pointer_count"], 9)  # 6 stable + 3 beta

            # Every immutable object must precede every mutable pointer.
            cache_controls = [cc for _, cc, _ in calls]
            first_mutable = cache_controls.index(cdn.MUTABLE_CACHE_CONTROL)
            self.assertEqual(first_mutable, 27)
            self.assertTrue(all(cc == cdn.IMMUTABLE_CACHE_CONTROL for cc in cache_controls[:first_mutable]))
            self.assertTrue(all(cc == cdn.MUTABLE_CACHE_CONTROL for cc in cache_controls[first_mutable:]))

            stable_payloads = [body for dest, _, body in calls if dest.endswith("/latest/stable.json")]
            self.assertEqual(len(stable_payloads), 1)
            stable = json.loads(stable_payloads[0].decode("utf-8"))
            self.assertEqual(stable["version"], "2026.12.4")
            self.assertEqual(
                stable["downloads"]["macos_arm64"]["url"],
                "https://dl.example.com/releases/download/v2026.12.4/Neha-2026.12.4-mac-arm64.dmg",
            )
            self.assertEqual(
                stable["downloads"]["relay_linux_aarch64"]["filename"],
                "neha-relay-v2026.12.4-linux-aarch64.tar.gz",
            )

    def test_prestage_mode_skips_all_mutable_pointers(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_complete_bundle(root)
            calls: list[list[str]] = []

            def fake_runner(cmd: list[str]) -> subprocess.CompletedProcess[str]:
                calls.append(cmd)
                return subprocess.CompletedProcess(cmd, 0, "", "")

            summary = cdn.upload_bundle(
                root,
                tag="v2026.12.4",
                version="2026.12.4",
                build_id="abcdef012345",
                base_url="https://dl.example.com/releases",
                bucket="neha-cdn",
                endpoint="https://example.r2.cloudflarestorage.com",
                repo="suraciii/neha",
                promote_stable=False,
                promote_beta=False,
                runner=fake_runner,
            )
            self.assertEqual(summary["immutable_count"], 27)
            self.assertEqual(summary["pointer_count"], 0)
            self.assertTrue(all(cdn.MUTABLE_CACHE_CONTROL not in cmd for cmd in calls))


if __name__ == "__main__":
    unittest.main()
