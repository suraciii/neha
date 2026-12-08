"""Unit tests for the worker Supervisor's request construction."""

import http.client
import json
import os
import shutil
import tempfile
import threading
import unittest
import urllib.parse
from pathlib import Path, PurePosixPath
from unittest import mock

os.environ.setdefault("NEHA_SUPERVISOR_TOKEN", "test")
import supervisor  # noqa: E402


class WorkerRequestTests(unittest.TestCase):
    def setUp(self) -> None:
        self.data = tempfile.TemporaryDirectory()
        self.workspaces = tempfile.TemporaryDirectory()
        self.spaces = tempfile.TemporaryDirectory()
        self.previous = supervisor.HOST_DATA_DIR
        self.previous_workspaces = supervisor.CONTAINER_WORKSPACES_DIR
        self.previous_spaces = supervisor.CONTAINER_SPACES_DIR
        supervisor.HOST_DATA_DIR = Path(self.data.name).resolve()
        supervisor.CONTAINER_WORKSPACES_DIR = Path(self.workspaces.name).resolve()
        supervisor.CONTAINER_SPACES_DIR = Path(self.spaces.name).resolve()
        (supervisor.HOST_DATA_DIR / "workspaces" / "01a22192-5fb4-705f-b0c8-9cf53048763a").mkdir(parents=True)
        (supervisor.CONTAINER_WORKSPACES_DIR / "01a22192-5fb4-705f-b0c8-9cf53048763a").mkdir()
        space = "01a22190-0000-7000-8000-000000000000"
        (supervisor.HOST_DATA_DIR / "spaces" / space / "workspaces" / "01a22191-0000-7000-8000-000000000000").mkdir(parents=True)
        (supervisor.CONTAINER_SPACES_DIR / space / "workspaces" / "01a22191-0000-7000-8000-000000000000").mkdir(parents=True)

    def tearDown(self) -> None:
        supervisor.HOST_DATA_DIR = self.previous
        supervisor.CONTAINER_WORKSPACES_DIR = self.previous_workspaces
        supervisor.CONTAINER_SPACES_DIR = self.previous_spaces
        self.data.cleanup()
        self.workspaces.cleanup()
        self.spaces.cleanup()

    def request(self) -> dict:
        return supervisor.container_config(
            "01a22192-5fb4-705f-b0c8-9cf53048763a",
            "workspaces/01a22192-5fb4-705f-b0c8-9cf53048763a",
            "worker-token",
        )

    def test_a_worker_has_no_public_port_and_only_its_workspace(self) -> None:
        request = self.request()
        host = request["HostConfig"]
        self.assertEqual(
            host["Binds"],
            [
                str(
                    supervisor.HOST_DATA_DIR
                    / "workspaces"
                    / "01a22192-5fb4-705f-b0c8-9cf53048763a"
                )
                + ":/workspace:rw"
            ],
        )
        self.assertTrue(host["ReadonlyRootfs"])
        self.assertEqual(host["CapDrop"], ["ALL"])
        self.assertTrue(host["Init"])
        self.assertIn("no-new-privileges", host["SecurityOpt"])
        self.assertEqual(host["Tmpfs"]["/tmp"].split(",")[:2], ["rw", "noexec"])
        self.assertNotIn("ExposedPorts", request)
        self.assertNotIn("PortBindings", host)

    def test_worker_image_is_optional_and_overrides_the_default(self) -> None:
        computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"
        workspace = f"workspaces/{computer}"
        self.assertEqual(
            supervisor.container_config(computer, workspace, "token")["Image"],
            supervisor.WORKER_IMAGE,
        )
        self.assertEqual(
            supervisor.container_config(computer, workspace, "token", image=" worker:v2 ")[
                "Image"
            ],
            "worker:v2",
        )
        with self.assertRaises(ValueError):
            supervisor.container_config(computer, workspace, "token", image=" ")

    def test_ensure_worker_creates_the_workspace_root(self) -> None:
        computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"
        workspace = f"workspaces/{computer}"
        container_root = supervisor.CONTAINER_WORKSPACES_DIR / computer
        shutil.rmtree(container_root)
        created: list[dict] = []

        def fake_docker(
            method: str, path: str, payload: dict | None = None
        ) -> dict | None:
            if method == "GET":
                raise supervisor.DockerError("Docker GET /containers/json: HTTP 404 not found")
            created.append(payload or {})
            return {"Id": "container"}

        with (
            mock.patch.object(supervisor, "docker", side_effect=fake_docker),
            mock.patch.object(supervisor.os, "geteuid", return_value=0, create=True),
            mock.patch.object(supervisor.os, "fchown", create=True) as fchown,
        ):
            self.assertEqual(
                supervisor.ensure_worker(computer, workspace, "token", image="worker:v2"),
                "container",
            )
        self.assertTrue(container_root.is_dir())
        self.assertEqual(created[0]["Image"], "worker:v2")
        fchown.assert_called_once()
        self.assertEqual(fchown.call_args.args[1:], (10001, 10001))

    computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"

    def worker_info(
        self,
        *,
        image: str = "sha256:current",
        running: bool = False,
        host: dict | None = None,
    ) -> dict:
        return {
            "Id": "existing-container",
            "Image": image,
            "Config": {
                "Labels": {"neha.worker": "1", "neha.computer": self.computer}
            },
            "HostConfig": dict(host or supervisor.worker_resources()),
            "State": {"Running": running},
        }

    def fake_docker(
        self,
        info: dict,
        *,
        image: str = "sha256:current",
        unknown_image: bool = False,
    ) -> tuple:
        calls: list[tuple] = []

        def handler(method: str, path: str, payload: dict | None = None) -> dict | None:
            calls.append((method, path, payload))
            if method == "GET" and path.startswith("/containers/"):
                return info
            if method == "GET" and path.startswith("/images/"):
                if unknown_image:
                    raise supervisor.DockerError("Docker GET /images/x: HTTP 404")
                return {"Id": image}
            if method == "DELETE" and path.startswith("/containers/"):
                return None
            if method == "POST" and path.startswith("/containers/create"):
                return {"Id": "created"}
            raise AssertionError(f"unexpected Docker call {method} {path}")

        return handler, calls

    def ensure(self, handler) -> str:
        with (
            mock.patch.object(supervisor, "docker", side_effect=handler),
            mock.patch.object(supervisor.os, "geteuid", return_value=0, create=True),
            mock.patch.object(supervisor.os, "fchown", create=True),
        ):
            return supervisor.ensure_worker(
                self.computer, f"workspaces/{self.computer}", "token"
            )

    def test_ensure_keeps_a_worker_that_matches(self) -> None:
        handler, calls = self.fake_docker(self.worker_info())
        self.assertEqual(self.ensure(handler), "existing-container")
        self.assertFalse(
            [call for call in calls if call[0] in ("DELETE", "POST")],
            calls,
        )

    def test_ensure_recreates_a_stopped_worker_when_the_image_changed(self) -> None:
        workspace = supervisor.CONTAINER_WORKSPACES_DIR / self.computer
        keep = supervisor.HOST_DATA_DIR / "workspaces" / self.computer / "keep.txt"
        keep.write_text("the Bot's work")
        handler, calls = self.fake_docker(
            self.worker_info(image="sha256:old"), image="sha256:rebuilt"
        )
        self.assertEqual(self.ensure(handler), "created")
        self.assertIn(("DELETE", "/containers/existing-container?force=1", None), calls)
        self.assertTrue(workspace.is_dir(), "the Workspace must survive a replacement")
        self.assertEqual(
            keep.read_text(),
            "the Bot's work",
            "a replacement must not clear the Workspace",
        )
        created = [payload for method, path, payload in calls if method == "POST"]
        self.assertEqual(len(created), 1)

    def test_ensure_keeps_a_running_worker_when_the_image_changed(self) -> None:
        handler, calls = self.fake_docker(
            self.worker_info(image="sha256:old", running=True), image="sha256:rebuilt"
        )
        self.assertEqual(self.ensure(handler), "existing-container")
        self.assertFalse(
            [call for call in calls if call[0] in ("DELETE", "POST")],
            calls,
        )

    def test_ensure_recreates_a_stopped_worker_when_the_pids_limit_changed(self) -> None:
        host = supervisor.worker_resources()
        host["PidsLimit"] = 256
        handler, calls = self.fake_docker(self.worker_info(host=host))
        self.assertEqual(self.ensure(handler), "created")
        self.assertIn(("DELETE", "/containers/existing-container?force=1", None), calls)

    def test_ensure_keeps_the_worker_when_the_image_cannot_be_inspected(self) -> None:
        # A resource drift is not actionable while the image a replacement
        # would start is unknown: deleting the container could leave the
        # Computer without a Worker.
        host = supervisor.worker_resources()
        host["PidsLimit"] = 256
        handler, calls = self.fake_docker(
            self.worker_info(image="sha256:old", host=host), unknown_image=True
        )
        self.assertEqual(self.ensure(handler), "existing-container")
        self.assertFalse(
            [call for call in calls if call[0] in ("DELETE", "POST")],
            calls,
        )

    def test_ensure_keeps_a_worker_whose_run_state_is_unknown(self) -> None:
        info = self.worker_info(image="sha256:old")
        info.pop("State")
        handler, calls = self.fake_docker(info, image="sha256:rebuilt")
        self.assertEqual(self.ensure(handler), "existing-container")
        self.assertFalse(
            [call for call in calls if call[0] in ("DELETE", "POST")],
            calls,
        )

    def test_worker_defaults_fit_a_desktop(self) -> None:
        host = self.request()["HostConfig"]
        self.assertEqual(host["Memory"], 2 * 1024**3)
        self.assertEqual(host["NanoCpus"], 2_000_000_000)
        self.assertEqual(host["PidsLimit"], 2048)
        self.assertEqual(host["ShmSize"], 256 * 1024**2)

    def test_ensure_worker_validates_computer_ownership_before_docker(self) -> None:
        computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"
        another = "01a22193-0000-7000-8000-000000000000"
        with mock.patch.object(supervisor, "docker") as docker:
            with self.assertRaises(ValueError):
                supervisor.ensure_worker(computer, f"workspaces/{another}", "token")
            docker.assert_not_called()

    def test_workspace_cannot_leave_the_data_directory(self) -> None:
        for workspace in (
            "workspaces/../../etc",
            "/etc",
            "other/01a22192-5fb4-705f-b0c8-9cf53048763a",
        ):
            with self.subTest(workspace=workspace):
                with self.assertRaises(ValueError):
                    supervisor.workspace_host_path(workspace)

    def test_a_workspace_symlink_outside_the_mount_is_refused(self) -> None:
        computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"
        outside = tempfile.TemporaryDirectory()
        try:
            link = supervisor.CONTAINER_WORKSPACES_DIR / computer
            if link.is_symlink():
                link.unlink()
            else:
                shutil.rmtree(link)
            link.symlink_to(Path(outside.name).resolve(), target_is_directory=True)
            with self.assertRaises(ValueError):
                supervisor.container_config(computer, f"workspaces/{computer}", "token")
        finally:
            outside.cleanup()
            link = supervisor.CONTAINER_WORKSPACES_DIR / computer
            if link.is_symlink():
                link.unlink()
            link.mkdir()

    def test_workspace_must_belong_to_the_computer(self) -> None:
        another = "01a22193-0000-7000-8000-000000000000"
        (supervisor.CONTAINER_WORKSPACES_DIR / another).mkdir()
        with self.assertRaises(ValueError):
            supervisor.container_config(
                "01a22192-5fb4-705f-b0c8-9cf53048763a",
                f"workspaces/{another}",
                "token",
            )

    def test_a_hosted_workspace_is_namespaced_to_its_space(self) -> None:
        space = "01a22190-0000-7000-8000-000000000000"
        computer = "01a22191-0000-7000-8000-000000000000"
        request = supervisor.container_config(
            computer, f"spaces/{space}/workspaces/{computer}", "token", space
        )
        self.assertEqual(request["Labels"]["neha.space_id"], space)
        self.assertEqual(
            request["HostConfig"]["Binds"],
            [
                str(
                    supervisor.HOST_DATA_DIR
                    / "spaces"
                    / space
                    / "workspaces"
                    / computer
                )
                + ":/workspace:rw"
            ],
        )
        with self.assertRaises(ValueError):
            supervisor.container_config(
                computer, f"spaces/{space}/workspaces/{computer}", "token", None
            )
        with self.assertRaises(ValueError):
            supervisor.container_config(
                computer,
                f"spaces/{space}/workspaces/{computer}",
                "token",
                "01a22199-0000-7000-8000-000000000000",
            )

    def test_a_hosted_workspace_parent_symlink_is_refused_before_create(self) -> None:
        space = "01a22190-0000-7000-8000-000000000000"
        computer = "01a22191-0000-7000-8000-000000000000"
        parent = supervisor.CONTAINER_SPACES_DIR / space
        outside = tempfile.TemporaryDirectory()
        try:
            shutil.rmtree(parent)
            parent.symlink_to(Path(outside.name).resolve(), target_is_directory=True)
            with self.assertRaises(ValueError):
                supervisor.workspace_container_path(
                    f"spaces/{space}/workspaces/{computer}", space, create=True
                )
            self.assertEqual(list(Path(outside.name).iterdir()), [])
        finally:
            outside.cleanup()

    def test_a_single_origin_public_host_is_accepted(self) -> None:
        space = "01a22190-0000-7000-8000-000000000000"
        computer = "01a22191-0000-7000-8000-000000000000"
        workspace = f"spaces/{space}/workspaces/{computer}"
        with mock.patch.object(supervisor, "PUBLIC_HOST", "neha.example.com"):
            # The bare deployment domain serves the Space in SingleOrigin mode;
            # it is not a subdomain and must skip the single-label address rule.
            for public_host in (
                "neha.example.com",
                "neha.example.com:443",
                "team-1.neha.example.com",
            ):
                with self.subTest(public_host=public_host):
                    request = supervisor.container_config(
                        computer, workspace, "token", space, public_host
                    )
                    self.assertIn(
                        f"NEHA_WORKER_HOST={public_host}", request["Env"]
                    )
            for public_host in (
                "other.example.com",
                "neha.example.com.evil",
                "bad_address.neha.example.com",
            ):
                with self.subTest(public_host=public_host):
                    with self.assertRaises(ValueError):
                        supervisor.container_config(
                            computer, workspace, "token", space, public_host
                        )

    def test_a_volume_mode_mounts_only_the_computer_subpath(self) -> None:
        computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"
        previous_workspaces = supervisor.WORKSPACES_VOLUME
        previous_spaces = supervisor.SPACES_VOLUME
        previous_data = supervisor.HOST_DATA_DIR
        try:
            supervisor.WORKSPACES_VOLUME = "neha-workspaces"
            supervisor.SPACES_VOLUME = ""
            # Volume mode needs no host bind path at all.
            supervisor.HOST_DATA_DIR = PurePosixPath("")
            request = supervisor.container_config(
                computer, f"workspaces/{computer}", "token"
            )
            host = request["HostConfig"]
            self.assertNotIn("Binds", host)
            self.assertEqual(
                host["Mounts"],
                [
                    {
                        "Type": "volume",
                        "Source": "neha-workspaces",
                        "Target": "/workspace",
                        "VolumeOptions": {"Subpath": computer},
                    }
                ],
            )
        finally:
            supervisor.WORKSPACES_VOLUME = previous_workspaces
            supervisor.SPACES_VOLUME = previous_spaces
            supervisor.HOST_DATA_DIR = previous_data

    def test_a_hosted_volume_mode_mounts_the_space_computer_subpath(self) -> None:
        space = "01a22190-0000-7000-8000-000000000000"
        computer = "01a22191-0000-7000-8000-000000000000"
        previous_workspaces = supervisor.WORKSPACES_VOLUME
        previous_spaces = supervisor.SPACES_VOLUME
        previous_data = supervisor.HOST_DATA_DIR
        try:
            supervisor.WORKSPACES_VOLUME = ""
            supervisor.SPACES_VOLUME = "neha-spaces"
            supervisor.HOST_DATA_DIR = PurePosixPath("")
            request = supervisor.container_config(
                computer,
                f"spaces/{space}/workspaces/{computer}",
                "token",
                space,
            )
            host = request["HostConfig"]
            self.assertNotIn("Binds", host)
            self.assertEqual(
                host["Mounts"],
                [
                    {
                        "Type": "volume",
                        "Source": "neha-spaces",
                        "Target": "/workspace",
                        "VolumeOptions": {
                            "Subpath": f"{space}/workspaces/{computer}"
                        },
                    }
                ],
            )
        finally:
            supervisor.WORKSPACES_VOLUME = previous_workspaces
            supervisor.SPACES_VOLUME = previous_spaces
            supervisor.HOST_DATA_DIR = previous_data

    def test_a_workspace_without_its_volume_or_host_directory_is_refused(self) -> None:
        computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"
        previous_workspaces = supervisor.WORKSPACES_VOLUME
        previous_data = supervisor.HOST_DATA_DIR
        try:
            supervisor.WORKSPACES_VOLUME = ""
            supervisor.HOST_DATA_DIR = PurePosixPath("")
            with self.assertRaises(ValueError):
                supervisor.container_config(
                    computer, f"workspaces/{computer}", "token"
                )
        finally:
            supervisor.WORKSPACES_VOLUME = previous_workspaces
            supervisor.HOST_DATA_DIR = previous_data

    def test_a_workspace_symlink_with_the_same_name_is_refused(self) -> None:
        computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"
        other = "01a22194-0000-7000-8000-000000000000"
        nested = supervisor.CONTAINER_WORKSPACES_DIR / other / "bot" / computer
        nested.mkdir(parents=True)
        link = supervisor.CONTAINER_WORKSPACES_DIR / computer
        if link.is_symlink():
            link.unlink()
        else:
            shutil.rmtree(link)
        link.symlink_to(nested, target_is_directory=True)
        with self.assertRaises(ValueError):
            supervisor.container_config(computer, f"workspaces/{computer}", "token")

    def test_egress_selects_a_network(self) -> None:
        previous = supervisor.WORKER_EGRESS
        try:
            supervisor.WORKER_EGRESS = "restricted"
            self.assertEqual(
                self.request()["HostConfig"]["NetworkMode"],
                supervisor.INTERNAL_NETWORK,
            )
            supervisor.WORKER_EGRESS = "auto"
            self.assertEqual(
                self.request()["HostConfig"]["NetworkMode"],
                supervisor.PUBLIC_NETWORK,
            )
            supervisor.WORKER_EGRESS = "open"
            self.assertEqual(
                self.request()["HostConfig"]["NetworkMode"],
                supervisor.PUBLIC_NETWORK,
            )
            supervisor.WORKER_EGRESS = "sometimes"
            with self.assertRaises(ValueError):
                self.request()
        finally:
            supervisor.WORKER_EGRESS = previous

    def test_memory_units(self) -> None:
        self.assertEqual(supervisor.memory_bytes("512m"), 512 * 1024**2)
        self.assertEqual(supervisor.memory_bytes("1g"), 1024**3)
        self.assertEqual(supervisor.memory_bytes("1024"), 1024)


class DeleteWorkerTests(unittest.TestCase):
    computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"

    def setUp(self) -> None:
        self.workspaces = tempfile.TemporaryDirectory()
        self.previous_workspaces = supervisor.CONTAINER_WORKSPACES_DIR
        supervisor.CONTAINER_WORKSPACES_DIR = Path(self.workspaces.name).resolve()
        (supervisor.CONTAINER_WORKSPACES_DIR / self.computer).mkdir()
        self.server = supervisor.ThreadingHTTPServer(
            ("127.0.0.1", 0), supervisor.Handler
        )
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
        supervisor.CONTAINER_WORKSPACES_DIR = self.previous_workspaces
        self.workspaces.cleanup()

    def delete(self) -> int:
        connection = http.client.HTTPConnection(
            "127.0.0.1", self.server.server_address[1], timeout=5
        )
        try:
            connection.request(
                "DELETE",
                f"/v1/workers/{self.computer}",
                headers={"Authorization": "Bearer test"},
            )
            response = connection.getresponse()
            response.read()
            return response.status
        finally:
            connection.close()

    def test_delete_of_a_missing_worker_answers_404(self) -> None:
        # Docker answers 404 for a container that does not exist; the Space
        # treats that as the Desktop already being gone, so the Supervisor must
        # pass 404 through instead of turning it into a 502.
        with mock.patch.object(supervisor, "docker") as docker:
            docker.side_effect = supervisor.DockerError(
                "Docker GET /containers/neha-worker-x/json: HTTP 404 not found"
            )
            self.assertEqual(self.delete(), 404)
            docker.assert_called_once()

    def test_delete_of_an_existing_worker_removes_the_container(self) -> None:
        calls: list[tuple[str, str]] = []

        def fake_docker(
            method: str, path: str, payload: dict | None = None
        ) -> dict | None:
            calls.append((method, path))
            return (
                {
                    "Id": "container",
                    "Config": {
                        "Labels": {
                            "neha.worker": "1",
                            "neha.computer": self.computer,
                        }
                    },
                }
                if method == "GET"
                else None
            )

        with mock.patch.object(supervisor, "docker", side_effect=fake_docker):
            self.assertEqual(self.delete(), 204)
        self.assertEqual([method for method, _ in calls], ["GET", "DELETE"])
        self.assertFalse((supervisor.CONTAINER_WORKSPACES_DIR / self.computer).exists())


class ResetTests(unittest.TestCase):
    computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"

    def setUp(self) -> None:
        self.workspaces = tempfile.TemporaryDirectory()
        self.previous_workspaces = supervisor.CONTAINER_WORKSPACES_DIR
        supervisor.CONTAINER_WORKSPACES_DIR = Path(self.workspaces.name).resolve()
        self.root = supervisor.CONTAINER_WORKSPACES_DIR / self.computer
        self.root.mkdir()
        supervisor.forget_reset_state(self.computer)
        self.worker_info = mock.patch.object(
            supervisor, "find_worker_info", return_value=None
        )
        self.worker_info.start()
        self.server = supervisor.ThreadingHTTPServer(
            ("127.0.0.1", 0), supervisor.Handler
        )
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
        self.worker_info.stop()
        supervisor.forget_reset_state(self.computer)
        supervisor.CONTAINER_WORKSPACES_DIR = self.previous_workspaces
        self.workspaces.cleanup()

    def request(
        self, method: str, path: str, headers: dict[str, str] | None = None
    ) -> tuple[int, dict]:
        connection = http.client.HTTPConnection(
            "127.0.0.1", self.server.server_address[1], timeout=5
        )
        request_headers = {"Authorization": "Bearer test"}
        request_headers.update(headers or {})
        try:
            connection.request(method, path, headers=request_headers)
            response = connection.getresponse()
            raw = response.read()
            return response.status, json.loads(raw) if raw else {}
        finally:
            connection.close()

    def test_reset_clears_every_entry_and_keeps_the_root(self) -> None:
        (self.root / ".hidden").write_text("hidden")
        nested = self.root / "bot"
        nested.mkdir()
        (nested / "work.txt").write_text("work")
        outside = tempfile.TemporaryDirectory()
        try:
            sentinel = Path(outside.name) / "sentinel.txt"
            sentinel.write_text("outside")
            (self.root / "alias").symlink_to(sentinel)

            status, body = self.request(
                "POST",
                f"/v1/workers/{self.computer}/reset",
                {"X-Neha-Epoch": "7"},
            )
            self.assertEqual((status, body), (202, {"generation": 1}))
            self.assertTrue(self.root.is_dir())
            self.assertEqual(list(self.root.iterdir()), [])
            self.assertEqual(sentinel.read_text(), "outside")
            status, body = self.request(
                "GET", f"/v1/workers/{self.computer}/reset"
            )
            self.assertEqual(status, 200)
            self.assertEqual(body, {"state": "complete", "generation": 1})
        finally:
            outside.cleanup()

    def test_reset_status_reports_none_running_and_complete(self) -> None:
        status, body = self.request("GET", f"/v1/workers/{self.computer}/reset")
        self.assertEqual((status, body), (200, {"state": "none", "generation": 0}))
        entered = threading.Event()
        release = threading.Event()
        original = supervisor.reset_workspace

        def blocked_reset(computer: str, space_id: str | None = None) -> None:
            entered.set()
            if not release.wait(timeout=5):
                raise RuntimeError("the test did not release reset")
            original(computer, space_id)

        result: list[tuple[int, dict]] = []
        with mock.patch.object(supervisor, "reset_workspace", side_effect=blocked_reset):
            worker = threading.Thread(
                target=lambda: result.append(
                    self.request("POST", f"/v1/workers/{self.computer}/reset")
                )
            )
            worker.start()
            try:
                self.assertTrue(entered.wait(timeout=5))
                status, body = self.request(
                    "GET", f"/v1/workers/{self.computer}/reset"
                )
                self.assertEqual(
                    (status, body), (200, {"state": "running", "generation": 1})
                )
                self.assertEqual(
                    self.request("POST", f"/v1/workers/{self.computer}/start")[0],
                    409,
                )
                self.assertEqual(
                    self.request("DELETE", f"/v1/workers/{self.computer}")[0],
                    409,
                )
            finally:
                release.set()
                worker.join(timeout=5)
        self.assertEqual(result, [(202, {"generation": 1})])
        self.assertEqual(
            self.request("GET", f"/v1/workers/{self.computer}/reset"),
            (200, {"state": "complete", "generation": 1}),
        )

    def test_reset_refuses_a_running_worker(self) -> None:
        (self.root / "sentinel.txt").write_text("keep me")
        with mock.patch.object(
            supervisor,
            "find_worker_info",
            return_value={"Id": "worker", "State": {"Running": True}},
        ):
            status, body = self.request(
                "POST", f"/v1/workers/{self.computer}/reset"
            )
        self.assertEqual(status, 409)
        self.assertIn("stop the Worker", body["error"])
        self.assertEqual((self.root / "sentinel.txt").read_text(), "keep me")
        self.assertEqual(
            self.request("GET", f"/v1/workers/{self.computer}/reset"),
            (200, {"state": "none", "generation": 0}),
        )

    def test_start_refuses_running_or_failed_reset_but_stop_remains_allowed(self) -> None:
        with (
            mock.patch.object(supervisor, "worker_id", return_value="worker"),
            mock.patch.object(supervisor, "docker") as docker,
        ):
            supervisor.begin_reset(self.computer)
            self.assertEqual(
                self.request("POST", f"/v1/workers/{self.computer}/start")[0],
                409,
            )
            supervisor.finish_reset(self.computer, 1, "failed")
            self.assertEqual(
                self.request("POST", f"/v1/workers/{self.computer}/start")[0],
                409,
            )
            docker.assert_not_called()
            self.assertEqual(
                self.request("POST", f"/v1/workers/{self.computer}/stop")[0],
                204,
            )
            docker.assert_called_once_with("POST", "/containers/worker/stop")

    def test_each_accepted_reset_advances_the_generation(self) -> None:
        for generation in (1, 2):
            self.assertEqual(
                self.request("POST", f"/v1/workers/{self.computer}/reset"),
                (202, {"generation": generation}),
            )
            self.assertEqual(
                self.request("GET", f"/v1/workers/{self.computer}/reset"),
                (200, {"state": "complete", "generation": generation}),
            )

    def test_generation_and_running_state_are_published_atomically(self) -> None:
        key = (None, self.computer)
        gap = threading.Event()
        allow = threading.Event()

        class PublishingLock:
            def __init__(self) -> None:
                self.lock = threading.RLock()
                self.generation_written = False
                self.running_written = False
                self.gap_armed = False

            def __enter__(self):
                self.lock.acquire()
                return self

            def __exit__(self, *_):
                self.lock.release()
                if self.gap_armed and self.generation_written and not self.running_written:
                    self.gap_armed = False
                    gap.set()
                    if not allow.wait(timeout=5):
                        raise RuntimeError("the test did not release the old lock gap")

        publishing = PublishingLock()

        class Generations(dict):
            def __setitem__(self, item, value):
                super().__setitem__(item, value)
                publishing.generation_written = True
                publishing.gap_armed = True

        class States(dict):
            def __setitem__(self, item, value):
                super().__setitem__(item, value)
                if value == "running":
                    publishing.running_written = True

        states = States({key: "complete"})
        generations = Generations({key: 0})
        reset_results: list[int] = []

        def reset() -> None:
            reset_results.append(supervisor.reset_worker(self.computer))

        with (
            mock.patch.object(supervisor, "RESET_STATE_LOCK", publishing),
            mock.patch.object(supervisor, "RESET_STATES", states),
            mock.patch.object(supervisor, "RESET_GENERATIONS", generations),
        ):
            reset_thread = threading.Thread(target=reset)
            reset_thread.start()
            old_gap = gap.wait(timeout=0.2)
            if old_gap:
                try:
                    status, body = self.request(
                        "GET", f"/v1/workers/{self.computer}/reset"
                    )
                    self.assertEqual(
                        (status, body), (200, {"state": "complete", "generation": 1})
                    )
                finally:
                    allow.set()
                    reset_thread.join(timeout=5)
                self.fail(
                    "GET observed the new generation between the two old lock acquisitions"
                )
            allow.set()
            reset_thread.join(timeout=5)
            self.assertFalse(reset_thread.is_alive())
            self.assertEqual(reset_results, [1])
            self.assertEqual(
                self.request("GET", f"/v1/workers/{self.computer}/reset"),
                (200, {"state": "complete", "generation": 1}),
            )

    def test_reset_refuses_a_symlinked_workspace_and_path_traversal(self) -> None:
        outside = tempfile.TemporaryDirectory()
        try:
            sentinel = Path(outside.name) / "sentinel.txt"
            sentinel.write_text("outside")
            shutil.rmtree(self.root)
            self.root.symlink_to(Path(outside.name), target_is_directory=True)
            status, _ = self.request(
                "POST", f"/v1/workers/{self.computer}/reset"
            )
            self.assertEqual(status, 400)
            self.assertEqual(sentinel.read_text(), "outside")
            self.assertEqual(
                self.request("POST", "/v1/workers/%2e%2e/reset")[0], 400
            )
        finally:
            outside.cleanup()

    def test_reset_keeps_using_the_opened_parent_directory(self) -> None:
        (self.root / "work.txt").write_text("clear me")
        root = supervisor.CONTAINER_WORKSPACES_DIR
        moved = root.with_name(root.name + "-moved")
        outside = tempfile.TemporaryDirectory()
        sentinel = Path(outside.name) / "sentinel.txt"
        sentinel.write_text("outside")
        original = supervisor.clear_directory_fd

        def replace_parent(directory_fd: int) -> None:
            os.rename(root, moved)
            root.symlink_to(Path(outside.name), target_is_directory=True)
            original(directory_fd)

        try:
            with mock.patch.object(
                supervisor, "clear_directory_fd", side_effect=replace_parent
            ):
                supervisor.reset_workspace(self.computer)
            self.assertEqual(list((moved / self.computer).iterdir()), [])
            self.assertEqual(sentinel.read_text(), "outside")
        finally:
            if root.is_symlink():
                root.unlink()
            if moved.exists():
                os.rename(moved, root)
            outside.cleanup()


class DeleteSpaceWorkersTests(unittest.TestCase):
    space = "01a22190-0000-7000-8000-000000000000"

    def setUp(self) -> None:
        self.spaces = tempfile.TemporaryDirectory()
        self.previous_spaces = supervisor.CONTAINER_SPACES_DIR
        supervisor.CONTAINER_SPACES_DIR = Path(self.spaces.name).resolve()
        self.workspaces = supervisor.CONTAINER_SPACES_DIR / self.space / "workspaces"
        self.workspaces.mkdir(parents=True)
        (self.workspaces / "sentinel.txt").write_text("keep me")
        self.server = supervisor.ThreadingHTTPServer(
            ("127.0.0.1", 0), supervisor.Handler
        )
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
        supervisor.CONTAINER_SPACES_DIR = self.previous_spaces
        self.spaces.cleanup()

    def delete(self, path: str, authorized: bool = True) -> int:
        connection = http.client.HTTPConnection(
            "127.0.0.1", self.server.server_address[1], timeout=5
        )
        headers = {"Authorization": "Bearer test"} if authorized else {}
        try:
            connection.request("DELETE", path, headers=headers)
            response = connection.getresponse()
            response.read()
            return response.status
        finally:
            connection.close()

    def post(self, path: str) -> int:
        connection = http.client.HTTPConnection(
            "127.0.0.1", self.server.server_address[1], timeout=5
        )
        headers = {"Authorization": "Bearer test"}
        try:
            connection.request("POST", path, headers=headers)
            response = connection.getresponse()
            response.read()
            return response.status
        finally:
            connection.close()

    def test_batch_delete_filters_labels_and_removes_every_worker(self) -> None:
        calls: list[tuple[str, str]] = []

        def fake_docker(
            method: str, path: str, payload: dict | None = None
        ) -> dict | None:
            calls.append((method, path))
            if method == "GET":
                return [{"Id": "worker-one"}, {"Id": "worker-two"}]
            return None

        with mock.patch.object(supervisor, "docker", side_effect=fake_docker):
            self.assertEqual(self.delete(f"/v1/spaces/{self.space}/workers"), 204)

        query = urllib.parse.parse_qs(urllib.parse.urlsplit(calls[0][1]).query)
        self.assertEqual(query["all"], ["1"])
        self.assertEqual(
            json.loads(query["filters"][0]),
            {
                "label": [
                    "neha.worker=1",
                    f"neha.space_id={self.space}",
                ]
            },
        )
        self.assertEqual(
            calls[1:],
            [
                ("POST", "/containers/worker-one/stop"),
                ("DELETE", "/containers/worker-one?force=1"),
                ("POST", "/containers/worker-two/stop"),
                ("DELETE", "/containers/worker-two?force=1"),
            ],
        )

    def test_batch_delete_is_idempotent_when_workers_disappear(self) -> None:
        calls: list[tuple[str, str]] = []

        def fake_docker(
            method: str, path: str, payload: dict | None = None
        ) -> dict | None:
            calls.append((method, path))
            if method == "GET":
                return [{"Id": "gone"}] if len(calls) == 1 else []
            raise supervisor.DockerError(f"Docker {method} {path}: HTTP 404 not found")

        with mock.patch.object(supervisor, "docker", side_effect=fake_docker):
            self.assertEqual(self.delete(f"/v1/spaces/{self.space}/workers"), 204)
            self.assertEqual(self.delete(f"/v1/spaces/{self.space}/workers"), 204)
        self.assertEqual(
            [method for method, _ in calls],
            ["GET", "POST", "DELETE", "GET"],
        )
        self.assertEqual(
            calls[1:3],
            [
                ("POST", "/containers/gone/stop"),
                ("DELETE", "/containers/gone?force=1"),
            ],
        )

    def test_batch_delete_preserves_workspaces_when_keep_data_is_true(self) -> None:
        with mock.patch.object(supervisor, "docker", return_value=[]):
            self.assertEqual(
                self.delete(f"/v1/spaces/{self.space}/workers?keep_data=true"), 204
            )
        self.assertEqual((self.workspaces / "sentinel.txt").read_text(), "keep me")

    def test_legacy_batch_delete_without_query_preserves_workspaces(self) -> None:
        with mock.patch.object(supervisor, "docker", return_value=[]):
            self.assertEqual(self.delete(f"/v1/spaces/{self.space}/workers"), 204)
        self.assertEqual((self.workspaces / "sentinel.txt").read_text(), "keep me")

    def test_batch_delete_purges_workspaces_only_for_explicit_false(self) -> None:
        with mock.patch.object(supervisor, "docker", return_value=[]):
            self.assertEqual(
                self.delete(f"/v1/spaces/{self.space}/workers?keep_data=false"), 204
            )
        self.assertFalse(self.workspaces.exists())

    def test_batch_delete_clears_only_that_spaces_reset_state(self) -> None:
        computer = "01a22191-0000-7000-8000-000000000000"
        other_space = "01a22192-0000-7000-8000-000000000000"
        other_computer = "01a22193-0000-7000-8000-000000000000"
        supervisor.begin_reset(computer, self.space)
        supervisor.finish_reset(computer, 1, "failed", self.space)
        supervisor.begin_reset(other_computer, other_space)
        try:
            with mock.patch.object(supervisor, "docker", return_value=[]):
                self.assertEqual(
                    self.delete(f"/v1/spaces/{self.space}/workers?keep_data=false"), 204
                )
            self.assertEqual(
                supervisor.reset_snapshot(computer, self.space), ("none", 0)
            )
            self.assertEqual(
                supervisor.reset_snapshot(other_computer, other_space),
                ("running", 1),
            )
        finally:
            supervisor.forget_reset_state(computer, self.space)
            supervisor.forget_reset_state(other_computer, other_space)

    def test_batch_delete_keep_data_preserves_reset_state(self) -> None:
        computer = "01a22191-0000-7000-8000-000000000000"
        try:
            for query in ("", "?keep_data=true"):
                with self.subTest(query=query):
                    generation = supervisor.begin_reset(computer, self.space)
                    supervisor.finish_reset(computer, generation, "failed", self.space)

                    def fake_docker(
                        method: str, path: str, payload: dict | None = None
                    ) -> dict | None:
                        if method == "GET":
                            return [{"Id": "worker"}]
                        return None

                    with mock.patch.object(
                        supervisor, "docker", side_effect=fake_docker
                    ) as docker:
                        self.assertEqual(
                            self.delete(f"/v1/spaces/{self.space}/workers{query}"), 204
                        )
                    self.assertEqual(
                        [call.args[:2] for call in docker.call_args_list],
                        [
                            ("GET", docker.call_args_list[0].args[1]),
                            ("POST", "/containers/worker/stop"),
                            ("DELETE", "/containers/worker?force=1"),
                        ],
                    )
                    self.assertEqual(
                        supervisor.reset_snapshot(computer, self.space),
                        ("failed", generation),
                    )
                    with (
                        mock.patch.object(supervisor, "worker_id", return_value="worker"),
                        mock.patch.object(supervisor, "docker") as start_docker,
                    ):
                        self.assertEqual(
                            self.post(
                                f"/v1/workers/{computer}/start?space_id={self.space}"
                            ),
                            409,
                        )
                    start_docker.assert_not_called()
        finally:
            supervisor.forget_reset_state(computer, self.space)

    def test_batch_delete_rejects_blank_and_repeated_keep_data(self) -> None:
        with mock.patch.object(supervisor, "docker") as docker:
            for query in ("keep_data=", "keep_data=true&keep_data=false", "keep_data=maybe"):
                with self.subTest(query=query):
                    self.assertEqual(
                        self.delete(f"/v1/spaces/{self.space}/workers?{query}"), 400
                    )
            docker.assert_not_called()
        self.assertEqual((self.workspaces / "sentinel.txt").read_text(), "keep me")

    def test_batch_delete_reports_partial_failure_for_retry(self) -> None:
        calls: list[tuple[str, str]] = []

        def fake_docker(
            method: str, path: str, payload: dict | None = None
        ) -> dict | None:
            calls.append((method, path))
            if method == "GET":
                return [{"Id": "one"}, {"Id": "two"}]
            if path == "/containers/two/stop":
                raise supervisor.DockerError("Docker POST /containers/two/stop: HTTP 500")
            return None

        with mock.patch.object(supervisor, "docker", side_effect=fake_docker):
            self.assertEqual(self.delete(f"/v1/spaces/{self.space}/workers"), 502)
        self.assertEqual(
            [method for method, _ in calls],
            ["GET", "POST", "DELETE", "POST"],
        )

    def test_batch_delete_rejects_invalid_paths_and_requires_authorization(self) -> None:
        invalid_paths = [
            f"/v1/spaces/{self.space[:-1]}/workers",
            f"/v1/spaces/{self.space.upper()}/workers",
            "/v1/spaces/%2e%2e/workers",
            f"/v1/spaces/{self.space}/workers/extra",
        ]
        with mock.patch.object(supervisor, "docker") as docker:
            for path in invalid_paths:
                with self.subTest(path=path):
                    self.assertIn(self.delete(path), (400, 404))
            self.assertEqual(self.delete(f"/v1/spaces/{self.space}/workers", False), 401)
            docker.assert_not_called()

    def test_space_cleanup_holds_the_space_lock_against_ensure(self) -> None:
        computer = "01a22191-0000-7000-8000-000000000000"
        entered = threading.Event()
        release = threading.Event()
        errors: list[Exception] = []

        def fake_docker(
            method: str, path: str, payload: dict | None = None
        ) -> dict | None:
            if method != "GET":
                raise AssertionError("cleanup must finish before ensure can create")
            entered.set()
            if not release.wait(timeout=5):
                raise RuntimeError("the test did not release cleanup")
            return []

        def cleanup() -> None:
            try:
                supervisor.delete_space_workers(self.space, True)
            except Exception as error:  # noqa: BLE001 - surfaced in the test thread
                errors.append(error)

        with mock.patch.object(supervisor, "docker", side_effect=fake_docker):
            worker = threading.Thread(target=cleanup)
            worker.start()
            try:
                self.assertTrue(entered.wait(timeout=5))
                with self.assertRaises(supervisor.ConflictError):
                    supervisor.ensure_worker(
                        computer,
                        f"spaces/{self.space}/workspaces/{computer}",
                        "token",
                        self.space,
                    )
            finally:
                release.set()
                worker.join(timeout=5)
        self.assertEqual(errors, [])

    def test_independent_computers_can_share_the_space_gate(self) -> None:
        first = "01a22191-0000-7000-8000-000000000000"
        second = "01a22192-0000-7000-8000-000000000000"
        entered = threading.Event()
        release = threading.Event()
        errors: list[Exception] = []

        def other_computer() -> None:
            try:
                with supervisor.computer_operation(second, self.space):
                    entered.set()
                    if not release.wait(timeout=5):
                        raise RuntimeError("the test did not release the Computer")
            except Exception as error:  # noqa: BLE001 - surfaced in the test thread
                errors.append(error)

        with supervisor.computer_operation(first, self.space):
            worker = threading.Thread(target=other_computer)
            worker.start()
            try:
                self.assertTrue(entered.wait(timeout=5))
            finally:
                release.set()
                worker.join(timeout=5)
        self.assertEqual(errors, [])


class StartupTests(unittest.TestCase):
    def test_startup_does_not_create_the_host_data_directory(self) -> None:
        with tempfile.TemporaryDirectory() as root:
            data = Path(root) / "missing" / "data"
            server = mock.Mock()
            server.serve_forever.side_effect = KeyboardInterrupt
            with (
                mock.patch.object(supervisor, "HOST_DATA_DIR", PurePosixPath(data)),
                mock.patch.object(supervisor, "WORKSPACES_VOLUME", ""),
                mock.patch.object(supervisor, "SPACES_VOLUME", ""),
                mock.patch.object(
                    supervisor, "ThreadingHTTPServer", return_value=server
                ),
            ):
                self.assertEqual(supervisor.main(), 0)
            self.assertFalse(data.exists())

    def test_the_host_path_is_joined_without_resolving(self) -> None:
        with tempfile.TemporaryDirectory() as root:
            data = Path(root) / "real"
            data.mkdir()
            link = Path(root) / "link"
            link.symlink_to(data, target_is_directory=True)
            with tempfile.TemporaryDirectory() as workspaces:
                workspace_root = Path(workspaces).resolve()
                computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"
                (workspace_root / computer).mkdir()
                with (
                    mock.patch.object(supervisor, "HOST_DATA_DIR", PurePosixPath(link)),
                    mock.patch.object(
                        supervisor, "CONTAINER_WORKSPACES_DIR", workspace_root
                    ),
                ):
                    host = supervisor.workspace_host_path(f"workspaces/{computer}")
            # A component is kept exactly as configured; the Docker daemon maps
            # it on the host, where the Supervisor's view of symlinks is wrong.
            self.assertEqual(host, str(link / "workspaces" / computer))

    def test_a_bind_mode_startup_requires_the_host_data_directory(self) -> None:
        server = mock.Mock()
        with (
            mock.patch.object(supervisor, "HOST_DATA_DIR", PurePosixPath("")),
            mock.patch.object(supervisor, "WORKSPACES_VOLUME", ""),
            mock.patch.object(supervisor, "SPACES_VOLUME", ""),
            mock.patch.object(
                supervisor, "ThreadingHTTPServer", return_value=server
            ),
        ):
            self.assertEqual(supervisor.main(), 2)
        server.assert_not_called()

    def test_a_bind_mode_startup_does_not_probe_the_docker_api(self) -> None:
        # A bind mount has worked since Docker API 1.43; a daemon that old
        # must start, so the compatibility mode performs no version probe and
        # rejects nothing at startup.
        with tempfile.TemporaryDirectory() as root:
            server = mock.Mock()
            server.serve_forever.side_effect = KeyboardInterrupt
            with (
                mock.patch.object(supervisor, "HOST_DATA_DIR", PurePosixPath(root)),
                mock.patch.object(supervisor, "WORKSPACES_VOLUME", ""),
                mock.patch.object(supervisor, "SPACES_VOLUME", ""),
                mock.patch.object(supervisor, "docker_version") as version,
                mock.patch.object(
                    supervisor, "ThreadingHTTPServer", return_value=server
                ),
            ):
                self.assertEqual(supervisor.main(), 0)
            version.assert_not_called()

    def test_a_bind_mode_startup_accepts_old_docker_apis(self) -> None:
        for api_version in ("1.43", "1.44"):
            with self.subTest(api_version=api_version):
                with tempfile.TemporaryDirectory() as root:
                    server = mock.Mock()
                    server.serve_forever.side_effect = KeyboardInterrupt
                    with (
                        mock.patch.object(
                            supervisor, "HOST_DATA_DIR", PurePosixPath(root)
                        ),
                        mock.patch.object(supervisor, "WORKSPACES_VOLUME", ""),
                        mock.patch.object(supervisor, "SPACES_VOLUME", ""),
                        mock.patch.object(
                            supervisor,
                            "docker_version",
                            return_value={"ApiVersion": api_version},
                        ) as version,
                        mock.patch.object(
                            supervisor, "ThreadingHTTPServer", return_value=server
                        ),
                    ):
                        self.assertEqual(supervisor.main(), 0)
                    version.assert_not_called()

    def test_each_mount_mode_selects_its_docker_api_version(self) -> None:
        response = mock.Mock(status=200)
        response.read.return_value = b"{}"
        connection = mock.Mock()
        connection.getresponse.return_value = response
        with (
            mock.patch.object(supervisor, "UnixHTTPConnection", return_value=connection),
            mock.patch.object(supervisor, "WORKSPACES_VOLUME", ""),
            mock.patch.object(supervisor, "SPACES_VOLUME", ""),
        ):
            supervisor.docker("GET", "/version")
            self.assertEqual(
                connection.request.call_args.args[1], "/v1.43/version"
            )
        with (
            mock.patch.object(supervisor, "UnixHTTPConnection", return_value=connection),
            mock.patch.object(supervisor, "WORKSPACES_VOLUME", "neha-workspaces"),
            mock.patch.object(supervisor, "SPACES_VOLUME", "neha-spaces"),
        ):
            supervisor.docker("GET", "/version")
            self.assertEqual(
                connection.request.call_args.args[1], "/v1.45/version"
            )

    def test_a_volume_mode_startup_refuses_an_old_docker_api(self) -> None:
        for api_version in ("1.43", "1.44"):
            with self.subTest(api_version=api_version):
                server = mock.Mock()
                with (
                    mock.patch.object(
                        supervisor, "WORKSPACES_VOLUME", "neha-workspaces"
                    ),
                    mock.patch.object(supervisor, "SPACES_VOLUME", "neha-spaces"),
                    mock.patch.object(
                        supervisor,
                        "docker_version",
                        return_value={"ApiVersion": api_version},
                    ),
                    mock.patch.object(
                        supervisor, "ThreadingHTTPServer", return_value=server
                    ),
                ):
                    self.assertEqual(supervisor.main(), 2)
                server.assert_not_called()

    def test_a_volume_mode_startup_refuses_an_unreadable_docker_version(self) -> None:
        server = mock.Mock()
        with (
            mock.patch.object(supervisor, "WORKSPACES_VOLUME", "neha-workspaces"),
            mock.patch.object(supervisor, "SPACES_VOLUME", "neha-spaces"),
            mock.patch.object(
                supervisor,
                "docker_version",
                side_effect=supervisor.DockerError("the socket is unavailable"),
            ),
            mock.patch.object(
                supervisor, "ThreadingHTTPServer", return_value=server
            ),
        ):
            self.assertEqual(supervisor.main(), 2)
        server.assert_not_called()

    def test_a_volume_mode_startup_requires_two_distinct_volumes(self) -> None:
        server = mock.Mock()
        with (
            mock.patch.object(supervisor, "WORKSPACES_VOLUME", "neha-workspaces"),
            mock.patch.object(supervisor, "SPACES_VOLUME", "neha-workspaces"),
            mock.patch.object(supervisor, "docker_version") as version,
            mock.patch.object(
                supervisor, "ThreadingHTTPServer", return_value=server
            ),
        ):
            self.assertEqual(supervisor.main(), 2)
        version.assert_not_called()
        server.assert_not_called()

    def test_a_volume_mode_startup_accepts_docker_api_1_45(self) -> None:
        server = mock.Mock()
        server.serve_forever.side_effect = KeyboardInterrupt
        with (
            mock.patch.object(supervisor, "WORKSPACES_VOLUME", "neha-workspaces"),
            mock.patch.object(supervisor, "SPACES_VOLUME", "neha-spaces"),
            mock.patch.object(
                supervisor,
                "docker_version",
                return_value={"ApiVersion": "1.45"},
            ),
            mock.patch.object(
                supervisor, "ThreadingHTTPServer", return_value=server
            ),
        ):
            self.assertEqual(supervisor.main(), 0)

    def test_the_api_version_check_accepts_1_45_and_refuses_older(self) -> None:
        for api_version, accepted in (
            ("1.44", False),
            ("1.45", True),
            ("1.47", True),
            ("2.0", True),
            ("1.45.1", False),
            ("", False),
            (None, False),
        ):
            with self.subTest(api_version=api_version):
                self.assertEqual(
                    supervisor.api_version_at_least(api_version), accepted
                )


class IdentifierAndSubpathTests(unittest.TestCase):
    computer = "01a22192-5fb4-705f-b0c8-9cf53048763a"
    space = "01a22190-0000-7000-8000-000000000000"

    def test_a_volume_subpath_refuses_the_root_and_escape_segments(self) -> None:
        for relative in ("", ".", "a/../b", "../b", "a/./b"):
            with self.subTest(relative=relative):
                with self.assertRaises(ValueError):
                    supervisor.volume_subpath(
                        PurePosixPath(relative), None, self.computer
                    )
        self.assertEqual(
            supervisor.volume_subpath(
                PurePosixPath(self.computer), None, self.computer
            ),
            self.computer,
        )
        self.assertEqual(
            supervisor.volume_subpath(
                PurePosixPath(self.space, "workspaces", self.computer),
                self.space,
                self.computer,
            ),
            f"{self.space}/workspaces/{self.computer}",
        )
        for relative, space_id in (
            (PurePosixPath(self.computer), self.space),
            (PurePosixPath(self.space, "workspaces", self.computer), None),
            (PurePosixPath(self.space, "workspaces"), self.space),
        ):
            with self.subTest(relative=str(relative), space_id=space_id):
                with self.assertRaises(ValueError):
                    supervisor.volume_subpath(relative, space_id, self.computer)

    def test_an_identifier_ending_in_a_newline_is_refused(self) -> None:
        for workspace in (
            f"workspaces/{self.computer}\n",
            f"spaces/{self.space}\n/workspaces/{self.computer}",
        ):
            with self.subTest(workspace=workspace):
                with self.assertRaises(ValueError):
                    supervisor.workspace_location(workspace)
        with self.assertRaises(ValueError):
            supervisor.container_config(
                self.computer + "\n",
                f"workspaces/{self.computer}\n",
                "token",
            )


if __name__ == "__main__":
    unittest.main()
