#!/usr/bin/env python3
"""Cluster scripts call only CLI surfaces the current binary still offers."""

from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]

# CLI surfaces retired with the protocol-44 cutover. A cluster script that
# still invokes one fails against the current binary before it can exercise
# the deployment.
RETIRED_SURFACES = (
    (r"\bbot\s+(?:grant|revoke|full-access)\b", "retired bot grant/revoke/full-access"),
    (r"\bbot\s+primary\s+set\b", "retired bot primary set"),
    (r"\bpreference\s+review-model\b", "retired preference review-model"),
    (r"\bstanding-work\b", "retired standing-work alias"),
    (r"\bvault\s+set\s+(?:secret|login)\b", "retired two-argument vault set"),
    (
        r"\bprovider\s+add\b[^\n]*--(?:context-limit|max-output|no-images|no-tools|thinks)\b",
        "retired provider add capability flags",
    ),
)


def logical_lines(text: str) -> list[str]:
    """Join shell line continuations and drop comments."""
    joined = re.sub(r"\\\n[ \t]*", " ", text)
    return [
        line
        for line in joined.splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]


def k8s_scripts() -> list[Path]:
    scripts = []
    for path in sorted((ROOT / "k8s").rglob("*.sh")):
        if "tests" in path.relative_to(ROOT).parts:
            continue
        scripts.append(path)
    return scripts


class ClusterScriptCliSurfaceTests(unittest.TestCase):
    def test_k8s_scripts_do_not_call_retired_cli_surfaces(self) -> None:
        scripts = k8s_scripts()
        self.assertIn(ROOT / "k8s/smoke.sh", scripts)
        self.assertIn(ROOT / "k8s/chaos.sh", scripts)
        for path in scripts:
            relative = path.relative_to(ROOT)
            for line in logical_lines(path.read_text(encoding="utf-8")):
                for pattern, reason in RETIRED_SURFACES:
                    match = re.search(pattern, line)
                    self.assertIsNone(
                        match,
                        f"{relative} calls {reason}: {line.strip()}",
                    )

    def test_cluster_scripts_keep_sizing_their_models_after_provider_add(self) -> None:
        for relative in ("k8s/smoke.sh", "k8s/chaos.sh"):
            text = (ROOT / relative).read_text(encoding="utf-8")
            logical = "\n".join(logical_lines(text))
            self.assertIn("model list --json", logical, relative)
            self.assertRegex(
                logical,
                r"\bmodel set\b[^\n]*--context-limit 8192[^\n]*--max-output 1024",
                relative,
            )


if __name__ == "__main__":
    unittest.main()
