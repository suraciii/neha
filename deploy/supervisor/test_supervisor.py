"""Unit tests for the worker Supervisor's request construction."""

import http.client
import json
import os
import shutil
import tempfile
import threading
import unittest
import urllib.parse
from pathlib import Path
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


class DeleteSpaceWorkersTests(unittest.TestCase):
    space = "01a22190-0000-7000-8000-000000000000"

    def setUp(self) -> None:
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


if __name__ == "__main__":
    unittest.main()
