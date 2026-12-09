#!/usr/bin/env python3
"""Deployment defaults stay on the unified single-Space runtime."""

from pathlib import Path
import unittest


ROOT = Path(__file__).resolve().parents[1]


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


if __name__ == "__main__":
    unittest.main()
