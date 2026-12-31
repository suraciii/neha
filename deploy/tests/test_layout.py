#!/usr/bin/env python3
"""Deployment defaults, Dockerfile invariants, and release workflow contracts."""

from pathlib import Path
import re
import tomllib
import unittest

import yaml


ROOT = Path(__file__).resolve().parents[1]
REPO_ROOT = ROOT.parent


class OverriddenMap(dict):
    """YAML mapping tagged with Docker Compose `!override`."""


class OverriddenList(list):
    """YAML sequence tagged with Docker Compose `!override`."""


class ComposeLoader(yaml.SafeLoader):
    """YAML SafeLoader that preserves Docker Compose `!override` tags."""


ComposeLoader.add_constructor(
    "!override",
    lambda loader, node: (
        OverriddenMap(loader.construct_mapping(node))
        if isinstance(node, yaml.MappingNode)
        else OverriddenList(loader.construct_sequence(node))
        if isinstance(node, yaml.SequenceNode)
        else loader.construct_scalar(node)
    ),
)


def load_yaml(path: Path) -> dict:
    with path.open(encoding="utf-8") as stream:
        data = yaml.load(stream, Loader=ComposeLoader)
    assert isinstance(data, dict), f"expected YAML mapping in {path}"
    return data


def load_yaml_docs(path: Path) -> list[dict]:
    with path.open(encoding="utf-8") as stream:
        return [doc for doc in yaml.load_all(stream, Loader=ComposeLoader) if doc]


def env_map(service: dict) -> dict[str, str]:
    raw = service.get("environment", {})
    if isinstance(raw, dict):
        return {str(k): "" if v is None else str(v) for k, v in raw.items()}
    result: dict[str, str] = {}
    for item in raw:
        key, _, val = str(item).partition("=")
        result[key] = val
    return result


def service_networks(service: dict) -> set[str]:
    nets = service.get("networks", [])
    return set(nets.keys()) if isinstance(nets, dict) else set(nets)


def container_env_entries(documents: list[dict], deployment_name: str) -> dict[str, dict]:
    deployment = next(
        doc
        for doc in documents
        if doc.get("kind") == "Deployment"
        and doc.get("metadata", {}).get("name") == deployment_name
    )
    container = deployment["spec"]["template"]["spec"]["containers"][0]
    return {
        entry["name"]: entry
        for entry in container.get("env", [])
        if "name" in entry
    }


def container_env(documents: list[dict], deployment_name: str) -> dict[str, str]:
    return {
        name: str(entry.get("value", ""))
        for name, entry in container_env_entries(documents, deployment_name).items()
    }


def dockerfile_stages(text: str) -> dict[str, str]:
    blocks = [
        block
        for block in re.split(r"(?m)^(?=FROM )", text)
        if block.startswith("FROM ")
    ]
    named: dict[str, str] = {}
    for index, block in enumerate(blocks):
        header = block.splitlines()[0]
        match = re.search(r"\bAS\s+(\S+)", header)
        named[match.group(1) if match else f"stage-{index}"] = block
    return named


class DeploymentLayoutTests(unittest.TestCase):
    def test_no_manifest_reads_the_retired_master_key(self) -> None:
        for path in ROOT.rglob("*"):
            if path.is_file() and path.suffix in {".yaml", ".yml", ".env", ".example"}:
                self.assertNotIn("NEHA_MASTER_KEY", path.read_text(encoding="utf-8"), path)

    def test_retired_deploy_artifacts_are_absent(self) -> None:
        self.assertFalse((ROOT / "supervisor").exists())
        self.assertFalse((ROOT / "worker.Dockerfile").exists())
        text_suffixes = {
            ".yaml",
            ".yml",
            ".Dockerfile",
            ".hcl",
            ".sh",
            ".py",
            ".md",
            ".env",
            ".example",
        }
        for path in ROOT.rglob("*"):
            rel = path.relative_to(ROOT)
            if (
                not path.is_file()
                or path == Path(__file__).resolve()
                or "__pycache__" in rel.parts
                or (rel.parts and rel.parts[0] == "data")
                or (
                    path.suffix not in text_suffixes
                    and not path.name.startswith(("Caddyfile", "Dockerfile"))
                )
            ):
                continue
            text = path.read_text(encoding="utf-8")
            self.assertNotIn("deploy/supervisor", text, path)
            self.assertNotIn("supervisor.py", text, path)
            self.assertNotIn("worker.Dockerfile", text, path)

    def test_compose_defaults_and_network_isolation(self) -> None:
        compose = load_yaml(ROOT / "compose.yml")
        services = compose["services"]
        postgres = services["postgres"]
        caddy = services["caddy"]
        space = services["space"]
        supervisor = services["supervisor"]

        space_env = env_map(space)
        self.assertEqual(space_env["NEHA_MULTI_SPACE"], "${NEHA_MULTI_SPACE:-0}")
        self.assertEqual(
            space_env["NEHA_REGISTRATION_MODE"], "${NEHA_REGISTRATION_MODE:-invite_only}"
        )
        self.assertEqual(
            space_env["NEHA_DEFAULT_SPACE_QUOTA"], "${NEHA_DEFAULT_SPACE_QUOTA:-1}"
        )
        self.assertNotIn("NEHA_MASTER_KEY", space_env)
        self.assertNotIn("NEHA_SINGLE_ORIGIN", space_env)
        for key in (
            "NEHA_DATABASE_URL",
            "NEHA_PG_INIT_DATABASE_URL",
            "NEHA_PG_RUNTIME_ROLE",
            "NEHA_ALLOW_PRIVATE_ENDPOINTS",
            "NEHA_OUTBOUND_PROXY",
            "NEHA_OUTBOUND_ALLOWLIST",
        ):
            self.assertIn(key, space_env)

        # Base Compose pulls published images rather than building from source.
        self.assertNotIn("build", space)
        self.assertNotIn("build", supervisor)
        self.assertIn("ghcr.io/suraciii}/neha-space:", space["image"])
        self.assertIn("ghcr.io/suraciii}/neha-supervisor:", supervisor["image"])
        self.assertIn("neha-worker:", space_env["NEHA_WORKER_IMAGE"])
        self.assertIn("neha-worker:", env_map(supervisor)["NEHA_WORKER_IMAGE"])

        # Network isolation: Postgres sits only on `database`; Supervisor stays
        # off `workers` and exposes no host ports; internal subnet keeps R1 range.
        self.assertEqual(service_networks(postgres), {"database"})
        self.assertTrue((ROOT / "postgres-init" / "01-neha-roles.sh").is_file())
        self.assertEqual(service_networks(supervisor), {"internal"})
        self.assertNotIn("ports", supervisor)
        self.assertIn("database", service_networks(space))
        ipam_configs = compose["networks"]["internal"]["ipam"]["config"]
        self.assertTrue(
            any(cfg.get("ip_range") == "172.28.0.0/25" for cfg in ipam_configs),
            "internal network must reserve 172.28.0.0/25 for R1",
        )

        # Caddyfile defaults to single-origin; Caddyfile.multi owns wildcard subdomains.
        self.assertTrue(
            any("${NEHA_CADDYFILE:-./Caddyfile}" in str(v) for v in caddy["volumes"])
        )
        self.assertNotIn("*.", (ROOT / "Caddyfile").read_text(encoding="utf-8"))
        self.assertIn("*.", (ROOT / "Caddyfile.multi").read_text(encoding="utf-8"))

        # Compose overrides keep their distinct contracts.
        dev = load_yaml(ROOT / "compose.dev.yml")["services"]
        for name in ("space", "supervisor"):
            self.assertIn("build", dev[name])
            self.assertEqual(dev[name]["build"]["dockerfile"], "deploy/space.Dockerfile")

        external = load_yaml(ROOT / "compose.external-proxy.yml")["services"]
        self.assertIn("bundled-caddy", external["caddy"]["profiles"])
        self.assertIsInstance(external["space"]["depends_on"], OverriddenMap)
        self.assertNotIn("caddy", external["space"]["depends_on"])
        self.assertTrue(
            any("127.0.0.1:" in str(p) for p in external["space"]["ports"])
        )
        self.assertIn("NEHA_TRUSTED_PROXIES", env_map(external["space"]))

        macos = load_yaml(ROOT / "compose.macos.yml")["services"]
        for service in ("init", "space", "supervisor"):
            self.assertIsInstance(macos[service]["volumes"], OverriddenList, service)
        self.assertEqual(env_map(macos["supervisor"])["NEHA_HOST_DATA_DIR"], "")
        self.assertIn("neha-workspaces:/workspaces:rw", macos["supervisor"]["volumes"])
        self.assertIn("neha-spaces:/spaces:rw", macos["supervisor"]["volumes"])

    def test_relay_compose_and_caddy_keep_relay_private(self) -> None:
        relay_root = ROOT / "relay"
        caddyfile = (relay_root / "Caddyfile").read_text(encoding="utf-8")
        self.assertIn("on_demand_tls", caddyfile)
        self.assertIn("ask http://relay:8081/internal/allow-tls", caddyfile)
        self.assertIn("reverse_proxy relay:8080", caddyfile)

        compose = load_yaml(relay_root / "compose.yml")
        caddy = compose["services"]["caddy"]
        relay = compose["services"]["relay"]
        self.assertEqual(compose["name"], "neha-relay")
        self.assertIn("80:80", caddy["ports"])
        self.assertIn("443:443", caddy["ports"])
        self.assertNotIn("ports", relay, "relay must not publish host ports directly")
        relay_env = env_map(relay)
        self.assertEqual(relay_env["NEHA_RELAY_TRUST_PROXY"], "true")
        self.assertEqual(relay_env["NEHA_RELAY_INTERNAL_LISTEN"], "0.0.0.0:8081")
        # Multi-user token config documents directory mount, never single-file mount.
        raw_compose = (relay_root / "compose.yml").read_text(encoding="utf-8")
        self.assertIn("./config:/etc/neha-relay:ro", raw_compose)
        self.assertNotIn("./tokens.toml", raw_compose)

        # Keep one canonical Compose filename in deploy/relay/; the separate
        # P2P relay template uses an explicit `-f` filename to avoid collisions.
        self.assertFalse(
            (relay_root / "docker-compose.yml").exists(),
            "deploy/relay/ must not carry both compose.yml and docker-compose.yml",
        )
        p2p_compose = load_yaml(relay_root / "p2p-relay.compose.yml")
        self.assertEqual(p2p_compose["name"], "neha-p2p-relay")
        self.assertEqual(
            p2p_compose["services"]["relay"]["build"]["dockerfile"],
            "deploy/relay/Dockerfile",
        )

    def test_k8s_admission_and_mail_defaults_are_explicit(self) -> None:
        base_docs = load_yaml_docs(ROOT / "k8s/base/space.yaml")
        base_entries = container_env_entries(base_docs, "neha-space")
        base_env = container_env(base_docs, "neha-space")
        host_env = container_env(
            load_yaml_docs(ROOT / "k8s/overlays/cluster/host.yaml"), "neha-host"
        )
        for env in (base_env, host_env):
            self.assertEqual(env["NEHA_REGISTRATION_MODE"], "invite_only")
            self.assertEqual(env["NEHA_DEFAULT_SPACE_QUOTA"], "1")
            self.assertEqual(env["NEHA_SMTP_URL"], "")
        for variable in ("NEHA_MAIL_URL", "NEHA_MAIL_TOKEN", "NEHA_MAIL_FROM"):
            self.assertEqual(host_env[variable], "")
        self.assertEqual(host_env["NEHA_MULTI_SPACE"], "1")

        # k8s/base and k8s/overlays/production are outside audit.py's cluster
        # overlays, so verify their standalone Postgres and ingress contracts here.
        self.assertEqual(base_entries["NEHA_DEPLOYMENT_MODE"].get("value"), "standalone")
        self.assertEqual(base_entries["NEHA_PG_RUNTIME_ROLE"].get("value"), "neha_runtime")
        self.assertEqual(
            base_entries["NEHA_DATABASE_URL"].get("valueFrom"),
            {"secretKeyRef": {"name": "neha-database", "key": "runtime-url"}},
        )
        self.assertNotIn("NEHA_MULTI_SPACE", base_entries)

        policy_names = {
            doc.get("metadata", {}).get("name")
            for doc in load_yaml_docs(ROOT / "k8s/base/network-policies.yaml")
            if doc.get("kind") == "NetworkPolicy"
        }
        self.assertIn("allow-space-postgres", policy_names)

        ingress_hosts: list[str] = []
        for doc in load_yaml_docs(ROOT / "k8s/overlays/production/ingress.yaml"):
            kind = doc.get("kind")
            spec = doc.get("spec") or {}
            if kind == "Ingress":
                for rule in spec.get("rules") or []:
                    if "host" in rule:
                        ingress_hosts.append(str(rule["host"]))
                for tls in spec.get("tls") or []:
                    ingress_hosts.extend(str(h) for h in (tls.get("hosts") or []))
            elif kind == "Certificate":
                ingress_hosts.extend(str(h) for h in (spec.get("dnsNames") or []))
        self.assertTrue(ingress_hosts)
        for host in ingress_hosts:
            self.assertFalse(
                host.startswith("*."),
                f"production overlay ingress must not declare wildcard host {host!r}",
            )

    def test_dockerfiles_match_toolchain_embedded_assets_and_non_root_runtime(self) -> None:
        dockerfile = (ROOT / "space.Dockerfile").read_text(encoding="utf-8")
        stages = dockerfile_stages(dockerfile)
        toolchain = tomllib.loads(
            (REPO_ROOT / "rust-toolchain.toml").read_text(encoding="utf-8")
        )["toolchain"]["channel"]

        for builder in (
            "rust-build-supervisor",
            "rust-build-worker",
            "rust-build-space",
            "rust-build-relay",
        ):
            self.assertIn(builder, stages)
            self.assertEqual(
                stages[builder].splitlines()[0],
                f"FROM rust:{toolchain}-bookworm AS {builder}",
            )
            self.assertNotIn("COPY apps", stages[builder])

        # Every file outside crates/ embedded by neha-app via include_bytes!/include_str!
        # must be copied into rust-build-space so container builds never drift from Cargo.
        external_include = re.compile(
            r'include_(?:bytes|str)!\s*\(\s*concat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*"/\.\./\.\./([^"]+)"\s*\)\s*\)'
        )
        embedded_paths: set[str] = set()
        for rs_file in (REPO_ROOT / "crates" / "neha-app" / "src").rglob("*.rs"):
            embedded_paths.update(external_include.findall(rs_file.read_text(encoding="utf-8")))
        self.assertTrue(embedded_paths)
        for rel_path in sorted(embedded_paths):
            self.assertTrue((REPO_ROOT / rel_path).is_file(), rel_path)
            self.assertIn(
                f"COPY {rel_path} ./{rel_path}",
                stages["rust-build-space"],
                f"rust-build-space must copy {rel_path} embedded by neha-app",
            )

        # Runtime images drop privileges and preserve security/packaging contracts.
        for runtime in ("worker", "space", "relay"):
            self.assertIn("USER 10001:10001", stages[runtime])
        self.assertIn("NEHA_DEPLOYMENT_MODE=standalone", stages["space"])
        self.assertIn('LABEL org.neha.egress-guard="1"', stages["worker"])
        self.assertIn("nftables", stages["worker"])
        self.assertIn("--require-hashes -r /tmp/office-requirements.txt", stages["worker"])
        self.assertIn("sha256sum -c -", stages["worker"])
        self.assertIn("/usr/local/bin/gh", stages["worker"])
        self.assertNotIn("ui-build", stages["supervisor"])
        self.assertNotIn("ui-build", stages["worker"])
        self.assertNotIn("ui-build", stages["relay"])
        self.assertNotIn("EXPOSE 8081", stages["relay"])

        # Office Python dependencies stay hash-locked binary-only wheels.
        requirements = (ROOT / "office-requirements.txt").read_text(encoding="utf-8")
        self.assertIn("--only-binary :all:", requirements)
        self.assertGreaterEqual(requirements.count("--hash=sha256:"), 100)

        # ui-build copies patched dependencies before pnpm install.
        workspace = (REPO_ROOT / "ui" / "pnpm-workspace.yaml").read_text(encoding="utf-8")
        patch_paths = re.findall(r'":\s*(patches/\S+)', workspace)
        self.assertTrue(patch_paths)
        for relative in patch_paths:
            self.assertTrue((REPO_ROOT / "ui" / relative).is_file(), relative)
        install = stages["ui-build"].index("pnpm install --frozen-lockfile")
        self.assertIn("COPY ui/patches ./patches", stages["ui-build"][:install])

        # k8s/supervisor.Dockerfile tracks the same Rust toolchain.
        k8s_supervisor = (ROOT / "k8s" / "supervisor.Dockerfile").read_text(encoding="utf-8")
        self.assertIn(f"FROM rust:{toolchain}-bookworm AS rust-build", k8s_supervisor)


class ReleaseAndNightlyWorkflowTests(unittest.TestCase):
    def setUp(self) -> None:
        self.release = load_yaml(REPO_ROOT / ".github" / "workflows" / "release.yml")
        self.release_promote = load_yaml(
            REPO_ROOT / ".github" / "workflows" / "release-promote.yml"
        )
        self.distribute_cdn = load_yaml(
            REPO_ROOT / ".github" / "workflows" / "distribute-cdn.yml"
        )
        self.nightly = load_yaml(REPO_ROOT / ".github" / "workflows" / "nightly.yml")

    def test_release_promote_is_least_privilege_and_serialized_with_release(self) -> None:
        self.assertEqual(
            self.release_promote["concurrency"]["group"],
            self.release["concurrency"]["group"],
            "release-promote.yml must share concurrency.group with release.yml",
        )
        self.assertIs(self.release_promote["concurrency"]["cancel-in-progress"], False)
        jobs = self.release_promote["jobs"]
        self.assertEqual(set(jobs), {"promote", "distribute-cdn"})
        perms = jobs["promote"].get("permissions") or {}
        self.assertNotIn("id-token", perms)
        self.assertNotIn("attestations", perms)
        promote_text = (
            REPO_ROOT / ".github" / "workflows" / "release-promote.yml"
        ).read_text(encoding="utf-8")
        self.assertNotIn("NEHA_RELEASE_SIGNING_KEY", promote_text)
        self.assertNotIn("ANDROID_KEYSTORE", promote_text)
        self.assertNotIn("secrets: inherit", promote_text)
        uses = [str(step.get("uses", "")) for step in jobs["promote"].get("steps", [])]
        self.assertFalse(
            any(u.startswith("Swatinem/rust-cache") for u in uses),
            "release-promote.yml must not use mutable rust-cache",
        )

    def test_distribute_cdn_is_least_privilege_and_serialized(self) -> None:
        jobs = self.distribute_cdn["jobs"]
        self.assertEqual(set(jobs), {"distribute"})
        concurrency = jobs["distribute"].get("concurrency") or {}
        self.assertEqual(concurrency.get("group"), "distribute-cdn")
        self.assertIs(concurrency.get("cancel-in-progress"), False)
        perms = jobs["distribute"].get("permissions") or {}
        self.assertEqual(perms.get("contents"), "read")
        self.assertNotIn("packages", perms)
        self.assertNotIn("id-token", perms)
        self.assertNotIn("attestations", perms)
        cdn_text = (
            REPO_ROOT / ".github" / "workflows" / "distribute-cdn.yml"
        ).read_text(encoding="utf-8")
        self.assertNotIn("NEHA_RELEASE_SIGNING_KEY", cdn_text)
        self.assertNotIn("ANDROID_KEYSTORE", cdn_text)
        self.assertNotIn("DEPLOY_DISPATCH_TOKEN", cdn_text)
        release_text = (
            REPO_ROOT / ".github" / "workflows" / "release.yml"
        ).read_text(encoding="utf-8")
        self.assertNotIn("secrets: inherit", release_text)

    def test_distribute_cdn_workflow_callers_and_tag_exclusion(self) -> None:
        for name, workflow in (
            ("release.yml", self.release),
            ("release-promote.yml", self.release_promote),
        ):
            cdn_job = workflow["jobs"]["distribute-cdn"]
            self.assertEqual(
                cdn_job.get("uses"),
                "./.github/workflows/distribute-cdn.yml",
                f"{name}:distribute-cdn must reference ./.github/workflows/distribute-cdn.yml",
            )
        channels_step = next(
            step
            for step in self.distribute_cdn["jobs"]["distribute"]["steps"]
            if step.get("id") == "channels"
        )
        run_script = str(channels_step.get("run", ""))
        self.assertNotIn(
            "--arg",
            run_script,
            "gh api does not support --arg; exclude ENVIRON[\"TAG\"] in awk instead",
        )
        exclude_pos = run_script.find('ENVIRON["TAG"]')
        latest_pos = run_script.find("android_release.py latest")
        self.assertNotEqual(exclude_pos, -1, 'channels step must exclude ENVIRON["TAG"]')
        self.assertNotEqual(latest_pos, -1, "channels step must invoke android_release.py latest")
        self.assertLess(
            exclude_pos,
            latest_pos,
            'channels step must exclude ENVIRON["TAG"] before piping to android_release.py latest',
        )

    def test_release_promote_verifies_draft_asset_sizes_and_digests_against_manifest(self) -> None:
        for workflow_name, job in (
            ("release.yml", self.release["jobs"]["publish"]),
            ("release-promote.yml", self.release_promote["jobs"]["promote"]),
        ):
            steps = job.get("steps", [])
            self.assertTrue(
                any("neha-release-manifest verify" in str(step.get("run", "")) for step in steps),
                f"{workflow_name} must verify manifest.json.sig",
            )
            verify_step = next(
                step
                for step in steps
                if "verify_release_draft.py" in str(step.get("run", ""))
            )
            run_script = str(verify_step.get("run", ""))
            self.assertIn("scripts/verify_release_draft.py", run_script, workflow_name)
            self.assertIn("--manifest", run_script, workflow_name)
            self.assertIn("--release-json", run_script, workflow_name)

        verifier_source = (REPO_ROOT / "scripts" / "verify_release_draft.py").read_text(
            encoding="utf-8"
        )
        self.assertIn("required_manifest_artifacts", verifier_source)
        self.assertIn('asset.get("size")', verifier_source)
        self.assertIn('asset.get("digest")', verifier_source)
        self.assertIn("sha256:", verifier_source)

    def test_attested_release_jobs_never_use_mutable_rust_cache(self) -> None:
        attested_jobs = 0
        for job_name, job in self.release["jobs"].items():
            uses = [str(step.get("uses", "")) for step in job.get("steps", [])]
            self.assertFalse(
                any(u.startswith("Swatinem/rust-cache") for u in uses),
                f"release.yml job {job_name} must not use mutable rust-cache",
            )
            if any(u.startswith("actions/attest-build-provenance@") for u in uses):
                attested_jobs += 1
        self.assertGreaterEqual(attested_jobs, 5)

    def test_release_publish_gates_on_all_platform_and_container_jobs(self) -> None:
        jobs = self.release["jobs"]
        self.assertEqual(
            set(jobs["publish"]["needs"]),
            {
                "validate",
                "windows",
                "macos-arm64",
                "linux",
                "linux-arm64",
                "android",
                "containers",
            },
        )
        self.assertNotIn("macos-x64", jobs)
        self.assertEqual(
            set(jobs["containers"]["needs"]),
            {
                "validate",
                "containers-space-amd64",
                "containers-auxiliary-amd64",
                "containers-space-arm64",
                "containers-auxiliary-arm64",
            },
        )
        self.assertEqual(jobs["containers-space-amd64"]["runs-on"], "ubuntu-24.04")
        self.assertEqual(jobs["containers-auxiliary-amd64"]["runs-on"], "ubuntu-24.04")
        self.assertEqual(jobs["containers-space-arm64"]["runs-on"], "ubuntu-24.04-arm")
        self.assertEqual(jobs["containers-auxiliary-arm64"]["runs-on"], "ubuntu-24.04-arm")
        self.assertEqual(jobs["linux-arm64"]["runs-on"], "ubuntu-24.04-arm")

    def test_container_merge_jobs_stay_native_and_least_privilege(self) -> None:
        for name, workflow in (("release.yml", self.release), ("nightly.yml", self.nightly)):
            for job_name, job in workflow["jobs"].items():
                uses = [str(step.get("uses", "")) for step in job.get("steps", [])]
                self.assertFalse(
                    any("docker/setup-qemu-action" in u for u in uses),
                    f"{name}:{job_name} must build natively without QEMU",
                )
            merge_perms = workflow["jobs"]["containers"].get("permissions") or {}
            self.assertNotIn("id-token", merge_perms, name)
            self.assertNotIn("attestations", merge_perms, name)

    def test_release_profile_owns_symbol_stripping(self) -> None:
        manifest = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        profiles = manifest["profile"]
        self.assertEqual(profiles["release"].get("strip"), "symbols")
        self.assertEqual(profiles["release-fast"].get("inherits"), "release")
        self.assertIs(profiles["release-fast"].get("lto"), False)
        self.assertNotIn("strip", profiles["release-fast"])
        for name, workflow in (("release.yml", self.release), ("nightly.yml", self.nightly)):
            wf_env = workflow.get("env") or {}
            self.assertNotIn("CARGO_PROFILE_RELEASE_STRIP", wf_env, name)
            self.assertNotIn("CARGO_PROFILE_RELEASE_FAST_STRIP", wf_env, name)
            for job_name, job in workflow["jobs"].items():
                job_env = job.get("env") or {}
                self.assertNotIn("CARGO_PROFILE_RELEASE_STRIP", job_env, f"{name}:{job_name}")
                self.assertNotIn("CARGO_PROFILE_RELEASE_FAST_STRIP", job_env, f"{name}:{job_name}")
                for step in job.get("steps", []):
                    step_env = step.get("env") or {}
                    self.assertNotIn("CARGO_PROFILE_RELEASE_STRIP", step_env, f"{name}:{job_name}")
                    self.assertNotIn(
                        "CARGO_PROFILE_RELEASE_FAST_STRIP", step_env, f"{name}:{job_name}"
                    )

    def test_nightly_keeps_short_artifact_retention_and_native_containers(self) -> None:
        jobs = self.nightly["jobs"]
        self.assertEqual(jobs["containers-space"]["runs-on"], "ubuntu-24.04")
        self.assertEqual(jobs["containers-space"]["needs"], "changes")
        self.assertEqual(jobs["containers-auxiliary"]["runs-on"], "ubuntu-24.04")
        self.assertEqual(jobs["containers-auxiliary"]["needs"], "changes")
        self.assertEqual(jobs["containers"]["runs-on"], "ubuntu-24.04")
        self.assertEqual(
            set(jobs["containers"]["needs"]),
            {"changes", "containers-space", "containers-auxiliary"},
        )
        self.assertNotIn("containers-amd64", jobs)
        self.assertNotIn("containers-arm64", jobs)
        self.assertNotIn("containers-space-arm64", jobs)
        self.assertNotIn("containers-auxiliary-arm64", jobs)
        self.assertNotIn("linux-arm64", jobs)
        self.assertNotIn("macos-intel", jobs)
        win_runs = "\n".join(str(s.get("run", "")) for s in jobs["installer"].get("steps", []))
        mac_runs = "\n".join(str(s.get("run", "")) for s in jobs["macos"].get("steps", []))
        self.assertIn("package:win -- --profile release-fast", win_runs)
        self.assertIn("package:mac -- --arch arm64 --profile release-fast", mac_runs)
        self.assertNotIn("cargo test", win_runs)
        rel_win_runs = "\n".join(
            str(s.get("run", "")) for s in self.release["jobs"]["windows"].get("steps", [])
        )
        rel_mac_runs = "\n".join(
            str(s.get("run", "")) for s in self.release["jobs"]["macos-arm64"].get("steps", [])
        )
        self.assertNotIn("--profile release-fast", rel_win_runs)
        self.assertNotIn("--profile release-fast", rel_mac_runs)
        bake_hcl = (ROOT / "docker-bake.hcl").read_text(encoding="utf-8")
        group_targets = {
            name: set(re.findall(r'"([^"]+)"', body))
            for name, body in re.findall(
                r'group\s+"([^"]+)"\s*\{\s*targets\s*=\s*\[([^\]]+)\]\s*\}',
                bake_hcl,
                re.DOTALL,
            )
        }
        self.assertIn("release", group_targets)
        self.assertIn("release-auxiliary", group_targets)
        self.assertNotIn("space", group_targets["release-auxiliary"])
        self.assertEqual(
            {"space"} | group_targets["release-auxiliary"],
            group_targets["release"],
            "space + release-auxiliary must be an exact disjoint partition of release",
        )
        for wf_name, wf, space_jobs, aux_jobs in (
            ("nightly.yml", self.nightly, ("containers-space",), ("containers-auxiliary",)),
            (
                "release.yml",
                self.release,
                ("containers-space-amd64", "containers-space-arm64"),
                ("containers-auxiliary-amd64", "containers-auxiliary-arm64"),
            ),
        ):
            for job_name in space_jobs:
                bake_targets = {
                    (step.get("with") or {}).get("targets")
                    for step in wf["jobs"][job_name].get("steps", [])
                    if str(step.get("uses", "")).startswith("docker/bake-action@")
                }
                self.assertEqual(bake_targets, {"space"}, f"{wf_name}:{job_name}")
            for job_name in aux_jobs:
                bake_targets = {
                    (step.get("with") or {}).get("targets")
                    for step in wf["jobs"][job_name].get("steps", [])
                    if str(step.get("uses", "")).startswith("docker/bake-action@")
                }
                self.assertEqual(bake_targets, {"release-auxiliary"}, f"{wf_name}:{job_name}")
            for job_name, job in wf["jobs"].items():
                runner = str(job.get("runs-on", ""))
                is_windows = "windows" in runner.lower()
                for step in job.get("steps", []):
                    shell = str(step.get("shell", ""))
                    run_cmd = str(step.get("run", ""))
                    if not is_windows:
                        self.assertNotEqual(
                            shell,
                            "pwsh",
                            f"{wf_name}:{job_name} runs on {runner!r} and must not use shell: pwsh",
                        )
                        self.assertNotIn(
                            "Add-MpPreference",
                            run_cmd,
                            f"{wf_name}:{job_name} runs on {runner!r} and must not invoke Add-MpPreference",
                        )
        upload_steps = 0
        for job_name, job in jobs.items():
            for step in job.get("steps", []):
                uses = str(step.get("uses", ""))
                if uses.startswith("actions/upload-artifact@"):
                    upload_steps += 1
                    days = (step.get("with") or {}).get("retention-days")
                    self.assertIsNotNone(
                        days,
                        f"nightly.yml job {job_name} upload-artifact step must set retention-days",
                    )
                    self.assertLessEqual(int(days), 5, f"{job_name}: {days}")
        self.assertGreater(upload_steps, 0)


if __name__ == "__main__":
    unittest.main()
