#!/usr/bin/env python3
"""Unit tests for deploy/smoke_nightly_containers.py."""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import smoke_nightly_containers as smoke


class SmokeNightlyContainersTests(unittest.TestCase):
    def test_parse_workspace_version(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cargo = Path(tmp) / "Cargo.toml"
            cargo.write_text('[workspace.package]\nversion = "2026.12.1"\n', encoding="utf-8")
            self.assertEqual(smoke.parse_workspace_version(cargo), "2026.12.1")

    def test_manifest_contains_platform_handles_index_and_single_manifest(self) -> None:
        index = {
            "manifests": [
                {"platform": None},
                {"platform": {"os": "linux", "architecture": "amd64"}},
                {"platform": {"os": "unknown", "architecture": "unknown"}},
            ]
        }
        self.assertTrue(smoke.manifest_contains_platform(index, "linux/amd64"))
        self.assertFalse(smoke.manifest_contains_platform(index, "linux/arm64"))
        self.assertTrue(smoke.manifest_contains_platform({"schemaVersion": 2}, "linux/amd64"))

    def test_verify_and_smoke_checks_all_images_and_static_worker_tools(self) -> None:
        calls: list[list[str]] = []

        def fake_run(cmd: list[str], *, check: bool = True) -> subprocess.CompletedProcess[str]:
            calls.append(cmd)
            if cmd[:3] == ["docker", "manifest", "inspect"]:
                return subprocess.CompletedProcess(cmd, 0, "", "")
            if cmd[:4] == ["docker", "buildx", "imagetools", "inspect"]:
                payload = '{"manifests":[{"platform":{"os":"linux","architecture":"amd64"}}]}'
                return subprocess.CompletedProcess(cmd, 0, payload, "")
            if cmd[:2] == ["docker", "pull"]:
                return subprocess.CompletedProcess(cmd, 0, "", "")
            if cmd[:3] == ["docker", "image", "rm"]:
                return subprocess.CompletedProcess(cmd, 0, "", "")
            if cmd[:2] == ["docker", "inspect"]:
                if "{{.Os}}/{{.Architecture}}" in cmd:
                    return subprocess.CompletedProcess(cmd, 0, "linux/amd64\n", "")
                return subprocess.CompletedProcess(cmd, 0, "1\n", "")
            if cmd[:2] == ["docker", "run"]:
                if "--entrypoint" not in cmd:
                    return subprocess.CompletedProcess(cmd, 2, "", "neha-supervisor-k8s: missing env\n")
                entrypoint = cmd[cmd.index("--entrypoint") + 1]
                if entrypoint == "test":
                    return subprocess.CompletedProcess(cmd, 0, "", "")
                if entrypoint == "neha":
                    image = cmd[cmd.index("--entrypoint") + 2]
                    if "neha-worker" in image:
                        return subprocess.CompletedProcess(cmd, 0, "neha-worker 2026.12.1\n", "")
                    return subprocess.CompletedProcess(cmd, 0, "neha 2026.12.1\n", "")
                return subprocess.CompletedProcess(cmd, 0, f"{entrypoint} 2026.12.1\n", "")
            raise AssertionError(f"unexpected command: {cmd}")

        smoke.verify_and_smoke(
            registry="ghcr.io/suraciii",
            tag="nightly-20261225-g1234567",
            channel_tag="nightly",
            workspace_version="2026.12.1",
            platform="linux/amd64",
            runner=fake_run,
        )
        pulled = [cmd[2] for cmd in calls if cmd[:2] == ["docker", "pull"]]
        removed = [cmd[4] for cmd in calls if cmd[:3] == ["docker", "image", "rm"]]
        expected = [f"ghcr.io/suraciii/{image}:nightly-20261225-g1234567" for image in smoke.IMAGES]
        self.assertEqual(pulled, expected)
        self.assertEqual(removed, expected)
        for tool in ("/bin/nft", "/bin/tini"):
            self.assertIn(
                ["docker", "run", "--rm", "--entrypoint", tool,
                 "ghcr.io/suraciii/neha-worker-bin:nightly-20261225-g1234567", "--version"],
                calls,
            )

    def test_verify_and_smoke_fails_closed_on_wrong_arch(self) -> None:
        def fake_run(cmd: list[str], *, check: bool = True) -> subprocess.CompletedProcess[str]:
            if cmd[:4] == ["docker", "buildx", "imagetools", "inspect"]:
                payload = '{"manifests":[{"platform":{"os":"linux","architecture":"arm64"}}]}'
                return subprocess.CompletedProcess(cmd, 0, payload, "")
            return subprocess.CompletedProcess(cmd, 0, "", "")

        with self.assertRaisesRegex(RuntimeError, "lacks linux/amd64"):
            smoke.verify_and_smoke(
                registry="ghcr.io/suraciii",
                tag="nightly-20261225-g1234567",
                channel_tag="nightly",
                workspace_version="2026.12.1",
                platform="linux/amd64",
                runner=fake_run,
            )

    def test_verify_and_smoke_supports_multiarch_release_without_channel_tag(self) -> None:
        inspected_refs: list[str] = []

        def fake_run(cmd: list[str], *, check: bool = True) -> subprocess.CompletedProcess[str]:
            if cmd[:3] == ["docker", "manifest", "inspect"]:
                inspected_refs.append(cmd[3])
                return subprocess.CompletedProcess(cmd, 0, "", "")
            if cmd[:4] == ["docker", "buildx", "imagetools", "inspect"]:
                payload = (
                    '{"manifests":['
                    '{"platform":{"os":"linux","architecture":"amd64"}},'
                    '{"platform":{"os":"linux","architecture":"arm64"}}'
                    "]}"
                )
                return subprocess.CompletedProcess(cmd, 0, payload, "")
            if cmd[:2] in (["docker", "pull"], ["docker", "image"]):
                return subprocess.CompletedProcess(cmd, 0, "", "")
            if cmd[:2] == ["docker", "inspect"]:
                if "{{.Os}}/{{.Architecture}}" in cmd:
                    return subprocess.CompletedProcess(cmd, 0, "linux/amd64\n", "")
                return subprocess.CompletedProcess(cmd, 0, "1\n", "")
            if cmd[:2] == ["docker", "run"]:
                if "--entrypoint" not in cmd:
                    return subprocess.CompletedProcess(cmd, 2, "", "neha-supervisor-k8s: missing env\n")
                entrypoint = cmd[cmd.index("--entrypoint") + 1]
                if entrypoint == "test":
                    return subprocess.CompletedProcess(cmd, 0, "", "")
                if entrypoint == "neha":
                    image = cmd[cmd.index("--entrypoint") + 2]
                    if "neha-worker" in image:
                        return subprocess.CompletedProcess(cmd, 0, "neha-worker 2026.12.1\n", "")
                    return subprocess.CompletedProcess(cmd, 0, "neha 2026.12.1\n", "")
                return subprocess.CompletedProcess(cmd, 0, f"{entrypoint} 2026.12.1\n", "")
            raise AssertionError(f"unexpected command: {cmd}")

        smoke.verify_and_smoke(
            registry="ghcr.io/suraciii",
            tag="2026.12.1",
            channel_tag=None,
            workspace_version="2026.12.1",
            platform="linux/amd64",
            required_platforms=("linux/amd64", "linux/arm64"),
            runner=fake_run,
        )
        self.assertEqual(
            inspected_refs,
            [f"ghcr.io/suraciii/{image}:2026.12.1" for image in smoke.IMAGES],
        )

    def test_verify_and_smoke_rejects_missing_secondary_required_platform(self) -> None:
        def fake_run(cmd: list[str], *, check: bool = True) -> subprocess.CompletedProcess[str]:
            if cmd[:4] == ["docker", "buildx", "imagetools", "inspect"]:
                payload = '{"manifests":[{"platform":{"os":"linux","architecture":"amd64"}}]}'
                return subprocess.CompletedProcess(cmd, 0, payload, "")
            return subprocess.CompletedProcess(cmd, 0, "", "")

        with self.assertRaisesRegex(RuntimeError, "lacks linux/arm64"):
            smoke.verify_and_smoke(
                registry="ghcr.io/suraciii",
                tag="2026.12.1",
                channel_tag=None,
                workspace_version="2026.12.1",
                platform="linux/amd64",
                required_platforms=("linux/amd64", "linux/arm64"),
                runner=fake_run,
            )

    def test_verify_and_smoke_rejects_single_platform_manifest_when_multiarch_required(self) -> None:
        def fake_run(cmd: list[str], *, check: bool = True) -> subprocess.CompletedProcess[str]:
            if cmd[:4] == ["docker", "buildx", "imagetools", "inspect"]:
                payload = '{"schemaVersion":2}'
                return subprocess.CompletedProcess(cmd, 0, payload, "")
            return subprocess.CompletedProcess(cmd, 0, "", "")

        with self.assertRaisesRegex(RuntimeError, "lacks linux/amd64"):
            smoke.verify_and_smoke(
                registry="ghcr.io/suraciii",
                tag="2026.12.1",
                channel_tag=None,
                workspace_version="2026.12.1",
                platform="linux/amd64",
                required_platforms=("linux/amd64", "linux/arm64"),
                runner=fake_run,
            )


if __name__ == "__main__":
    unittest.main()
