#!/usr/bin/env python3
"""Unit tests for scripts/download_nightly.py."""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import download_nightly as dn


class DownloadNightlyTests(unittest.TestCase):
    def test_resolve_artifact_names(self) -> None:
        self.assertEqual(dn.resolve_artifact_names("linux"), ["neha-linux-x86_64"])
        self.assertEqual(dn.resolve_artifact_names("android"), ["neha-android-apk"])
        self.assertEqual(len(dn.resolve_artifact_names("all")), 4)
        with self.assertRaises(ValueError):
            dn.resolve_artifact_names("solaris")

    def test_download_resolves_latest_run_and_verifies_sidecar_sha256(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "artifacts"
            commands: list[list[str]] = []

            def fake_runner(cmd: list[str]) -> subprocess.CompletedProcess[str]:
                commands.append(cmd)
                if cmd[:3] == ["gh", "run", "list"]:
                    payload = [
                        {
                            "databaseId": 52877885986,
                            "headSha": "515531c6cf",
                            "createdAt": "2026-12-31T01:21:09Z",
                            "url": "https://github.com/suraciii/neha/actions/runs/52877885986",
                        }
                    ]
                    return subprocess.CompletedProcess(cmd, 0, json.dumps(payload), "")
                if cmd[:3] == ["gh", "run", "download"]:
                    tarball = out_dir / "neha-nightly-linux-x86_64.tar.gz"
                    data = b"tarball-bytes"
                    tarball.write_bytes(data)
                    digest = hashlib.sha256(data).hexdigest()
                    (out_dir / "neha-nightly-linux-x86_64.tar.gz.sha256").write_text(
                        f"{digest}  {tarball.name}\n",
                        encoding="utf-8",
                    )
                    return subprocess.CompletedProcess(cmd, 0, "", "")
                raise AssertionError(f"unexpected command: {cmd}")

            result = dn.download_artifacts(
                repo="suraciii/neha",
                platform="linux",
                out_dir=out_dir,
                runner=fake_runner,
            )
            self.assertEqual(result["run_id"], "52877885986")
            self.assertEqual(len(result["verified_sha256"]), 1)
            self.assertIn("--name", commands[1])
            self.assertIn("neha-linux-x86_64", commands[1])

    def test_verify_sidecar_checksums_rejects_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "neha.tar.gz").write_bytes(b"real")
            (root / "neha.tar.gz.sha256").write_text("0" * 64 + "  neha.tar.gz\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "sha256 mismatch"):
                dn.verify_sidecar_checksums(root)

    def test_rejects_non_numeric_run_id(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(ValueError, "invalid run id"):
                dn.download_artifacts(
                    repo="suraciii/neha",
                    platform="android",
                    out_dir=Path(tmp),
                    run_id="not-a-number",
                )


if __name__ == "__main__":
    unittest.main()
