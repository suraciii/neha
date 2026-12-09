#!/usr/bin/env python3
"""Deployment defaults stay on the unified single-Space runtime."""

from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]


def service_block(compose: str, name: str) -> str:
    match = re.search(
        rf"^  {re.escape(name)}:\n(.*?)(?=^  [a-zA-Z0-9_-]+:|\n[a-zA-Z0-9_-]+:|\Z)",
        compose,
        flags=re.MULTILINE | re.DOTALL,
    )
    if match is None:
        raise AssertionError(f"missing service {name!r} in compose file")
    return match.group(1)


class DeploymentLayoutTests(unittest.TestCase):
    def test_compose_defaults_to_one_origin_and_one_caddyfile(self) -> None:
        compose = (ROOT / "compose.yml").read_text(encoding="utf-8")
        self.assertIn("NEHA_MULTI_SPACE: ${NEHA_MULTI_SPACE:-0}", compose)
        self.assertIn("NEHA_REGISTRATION_MODE: ${NEHA_REGISTRATION_MODE:-invite_only}", compose)
        self.assertIn("NEHA_DEFAULT_SPACE_QUOTA: ${NEHA_DEFAULT_SPACE_QUOTA:-1}", compose)
        self.assertIn("NEHA_ALLOW_PRIVATE_ENDPOINTS: ${NEHA_ALLOW_PRIVATE_ENDPOINTS:-}", compose)
        self.assertIn("${NEHA_CADDYFILE:-./Caddyfile}", compose)
        self.assertNotIn("NEHA_MASTER_KEY", compose)
        single = (ROOT / "Caddyfile").read_text(encoding="utf-8")
        multi = (ROOT / "Caddyfile.multi").read_text(encoding="utf-8")
        self.assertNotIn("*.", single)
        self.assertIn("*.", multi)

    def test_no_manifest_reads_the_retired_master_key(self) -> None:
        for path in ROOT.rglob("*"):
            if path.is_file() and path.suffix in {".yaml", ".yml", ".env", ".example"}:
                self.assertNotIn("NEHA_MASTER_KEY", path.read_text(encoding="utf-8"), path)

    def test_kubernetes_single_space_overlays_do_not_opt_into_multi_space(self) -> None:
        for relative in ("k8s/base/space.yaml", "k8s/overlays/production/kustomization.yaml"):
            self.assertNotIn("NEHA_MULTI_SPACE", (ROOT / relative).read_text(encoding="utf-8"))
        ingress = (ROOT / "k8s/overlays/production/ingress.yaml").read_text(encoding="utf-8")
        self.assertNotIn("*.neha.example.com", ingress)

    def test_hosted_defaults_and_cluster_modes_are_explicit(self) -> None:
        base = (ROOT / "k8s/base/space.yaml").read_text(encoding="utf-8")
        self.assertIn("name: NEHA_DEPLOYMENT_MODE\n              value: standalone", base)
        dockerfile = (ROOT / "space.Dockerfile").read_text(encoding="utf-8")
        self.assertIn("NEHA_DEPLOYMENT_MODE=standalone", dockerfile)
        cluster = (ROOT / "k8s/overlays/cluster/space-patch.yaml").read_text(encoding="utf-8")
        self.assertIn('name: NEHA_MULTI_SPACE\n              value: "1"', cluster)
        for relative in (
            "k8s/overlays/cluster-single/host-patch.yaml",
            "k8s/overlays/cluster-single/space-patch.yaml",
        ):
            single = (ROOT / relative).read_text(encoding="utf-8")
            self.assertIn('name: NEHA_MULTI_SPACE\n              value: "0"', single)

    def test_python_supervisor_is_retired(self) -> None:
        self.assertFalse((ROOT / "supervisor").exists())
        text_suffixes = {".yaml", ".yml", ".Dockerfile", ".sh", ".py", ".md", ".env", ".example"}
        for path in ROOT.rglob("*"):
            rel = path.relative_to(ROOT)
            if (
                not path.is_file()
                or path == Path(__file__).resolve()
                or "__pycache__" in rel.parts
                or (rel.parts and rel.parts[0] == "data")
                or (path.suffix not in text_suffixes and not path.name.startswith(("Caddyfile", "Dockerfile")))
            ):
                continue
            text = path.read_text(encoding="utf-8")
            self.assertNotIn("deploy/supervisor", text, path)
            self.assertNotIn("supervisor.py", text, path)

    def test_space_dockerfile_defines_slim_supervisor_stage_and_keeps_space_default(self) -> None:
        dockerfile = (ROOT / "space.Dockerfile").read_text(encoding="utf-8")
        stages = re.split(r"(?m)^(?=FROM )", dockerfile)
        stage_blocks = [block for block in stages if block.startswith("FROM ")]
        stage_headers = [block.splitlines()[0] for block in stage_blocks]
        self.assertEqual(len(stage_blocks), 4, stage_headers)
        self.assertIn(" AS rust-build", stage_headers[0])
        self.assertEqual(stage_headers[1], "FROM debian:bookworm-slim AS supervisor")
        self.assertIn(" AS ui-build", stage_headers[2])
        self.assertEqual(stage_headers[3], "FROM debian:bookworm-slim AS space")

        supervisor_stage = stage_blocks[1]
        self.assertIn(
            "COPY --from=rust-build /src/target/release/neha /usr/local/bin/neha",
            supervisor_stage,
        )
        self.assertIn("USER root", supervisor_stage)
        self.assertIn('ENTRYPOINT ["neha", "supervisor", "--mode", "standalone"]', supervisor_stage)
        self.assertNotIn("ui-build", supervisor_stage)
        self.assertNotIn("/app/ui", supervisor_stage)

        space_stage = stage_blocks[3]
        self.assertIn("USER 10001:10001", space_stage)
        self.assertIn('ENTRYPOINT ["neha", "serve", "--port", "7337", "--ui", "/app/ui"]', space_stage)

    def test_compose_supervisor_uses_rust_target_and_preserves_contract(self) -> None:
        compose = (ROOT / "compose.yml").read_text(encoding="utf-8")
        supervisor = service_block(compose, "supervisor")
        self.assertIn("image: neha-supervisor:dev", supervisor)
        self.assertIn(
            "    build:\n"
            "      context: ..\n"
            "      dockerfile: deploy/space.Dockerfile\n"
            "      target: supervisor\n",
            supervisor,
        )
        self.assertNotIn("./supervisor", supervisor)
        self.assertNotIn("python3", supervisor)
        self.assertNotIn("\n    ports:", supervisor)

        for expected in (
            "NEHA_SUPERVISOR_TOKEN: ${NEHA_SUPERVISOR_TOKEN:?set NEHA_SUPERVISOR_TOKEN in .env}",
            "NEHA_WORKER_IMAGE: ${NEHA_WORKER_IMAGE:-neha-worker:dev}",
            "NEHA_WORKER_INTERNAL_NETWORK: neha-internal",
            "NEHA_WORKER_PUBLIC_NETWORK: neha-workers",
            "NEHA_HOST_DATA_DIR: ${NEHA_HOST_DATA_DIR:-}",
            "NEHA_CONTAINER_WORKSPACES_DIR: /workspaces",
            "NEHA_CONTAINER_SPACES_DIR: /spaces",
            "NEHA_SPACE_URL: http://space:7337",
            "NEHA_PUBLIC_HOST: ${NEHA_DOMAIN:?set NEHA_DOMAIN in .env}",
            "NEHA_WORKER_EGRESS: ${NEHA_WORKER_EGRESS:-auto}",
            "NEHA_WORKER_CPUS: ${NEHA_WORKER_CPUS:-2.0}",
            "NEHA_WORKER_MEMORY: ${NEHA_WORKER_MEMORY:-2g}",
            "NEHA_WORKER_PIDS: ${NEHA_WORKER_PIDS:-2048}",
            "NEHA_WORKER_SHM_SIZE: ${NEHA_WORKER_SHM_SIZE:-256m}",
            "NEHA_LOG: ${NEHA_LOG:-info}",
            "NEHA_LOG_FORMAT: ${NEHA_LOG_FORMAT:-json}",
            "NEHA_ENV: ${NEHA_ENV:-production}",
            "- /var/run/docker.sock:/var/run/docker.sock",
            "- ./data/workspaces:/workspaces:rw",
            "- ./data/spaces:/spaces:rw",
            "- internal",
            "- workers",
        ):
            self.assertIn(expected, supervisor)

        macos = (ROOT / "compose.macos.yml").read_text(encoding="utf-8")
        macos_supervisor = service_block(macos, "supervisor")
        for expected in (
            "NEHA_WORKSPACES_VOLUME: neha-workspaces",
            "NEHA_SPACES_VOLUME: neha-spaces",
            'NEHA_HOST_DATA_DIR: ""',
            "volumes: !override",
            "- /var/run/docker.sock:/var/run/docker.sock",
            "- neha-workspaces:/workspaces:rw",
            "- neha-spaces:/spaces:rw",
        ):
            self.assertIn(expected, macos_supervisor)


if __name__ == "__main__":
    unittest.main()
