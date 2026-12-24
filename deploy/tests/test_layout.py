#!/usr/bin/env python3
"""Deployment defaults stay on the unified single-Space runtime."""

from pathlib import Path
import re
import tomllib
import unittest


ROOT = Path(__file__).resolve().parents[1]
REPO_ROOT = ROOT.parent


def cache_mounts(stage: str) -> dict[str, dict[str, str]]:
    mounts: dict[str, dict[str, str]] = {}
    for raw in re.findall(r"--mount=(\S+)", stage):
        options = dict(entry.split("=", 1) for entry in raw.split(",") if "=" in entry)
        if options.get("type") == "cache" and "target" in options:
            mounts[options["target"]] = options
    return mounts


def service_block(compose: str, name: str) -> str:
    match = re.search(
        rf"^  {re.escape(name)}:\n(.*?)(?=^  [a-zA-Z0-9_-]+:|\n[a-zA-Z0-9_-]+:|\Z)",
        compose,
        flags=re.MULTILINE | re.DOTALL,
    )
    if match is None:
        raise AssertionError(f"missing service {name!r} in compose file")
    return match.group(1)


def workflow_job(workflow: str, name: str) -> str:
    match = re.search(
        rf"^  {re.escape(name)}:\n(.*?)(?=^  [a-zA-Z0-9_-]+:|\Z)",
        workflow,
        flags=re.MULTILINE | re.DOTALL,
    )
    if match is None:
        raise AssertionError(f"missing workflow job {name!r}")
    return match.group(1)


class DeploymentLayoutTests(unittest.TestCase):
    def test_compose_defaults_to_one_origin_and_one_caddyfile(self) -> None:
        compose = (ROOT / "compose.yml").read_text(encoding="utf-8")
        self.assertIn("NEHA_MULTI_SPACE: ${NEHA_MULTI_SPACE:-0}", compose)
        self.assertIn("NEHA_REGISTRATION_MODE: ${NEHA_REGISTRATION_MODE:-invite_only}", compose)
        self.assertIn("NEHA_DEFAULT_SPACE_QUOTA: ${NEHA_DEFAULT_SPACE_QUOTA:-1}", compose)
        self.assertIn("NEHA_ALLOW_PRIVATE_ENDPOINTS: ${NEHA_ALLOW_PRIVATE_ENDPOINTS:-}", compose)
        self.assertIn("NEHA_OUTBOUND_PROXY: ${NEHA_OUTBOUND_PROXY:-}", compose)
        self.assertIn("NEHA_OUTBOUND_ALLOWLIST: ${NEHA_OUTBOUND_ALLOWLIST:-}", compose)
        self.assertIn("${NEHA_CADDYFILE:-./Caddyfile}", compose)
        self.assertNotIn("NEHA_MASTER_KEY", compose)
        self.assertNotIn("NEHA_SINGLE_ORIGIN", compose)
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
        self.assertIn("name: NEHA_DATABASE_URL", base)
        self.assertIn("name: neha-database", base)
        self.assertIn("key: runtime-url", base)
        self.assertIn("name: NEHA_PG_RUNTIME_ROLE\n              value: neha_runtime", base)
        base_net = (ROOT / "k8s/base/network-policies.yaml").read_text(encoding="utf-8")
        self.assertIn("name: allow-space-postgres", base_net)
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

    def test_cluster_host_and_single_space_manifests_state_admission_and_mail(
        self,
    ) -> None:
        host = (ROOT / "k8s/overlays/cluster/host.yaml").read_text(encoding="utf-8")
        base = (ROOT / "k8s/base/space.yaml").read_text(encoding="utf-8")
        for manifest in (host, base):
            self.assertIn(
                'name: NEHA_REGISTRATION_MODE\n              value: "invite_only"',
                manifest,
            )
            self.assertIn(
                'name: NEHA_DEFAULT_SPACE_QUOTA\n              value: "1"',
                manifest,
            )
        # The Host Pod is the one that registers Accounts and sends email, so it
        # carries the mail gateway settings; a copy of the single-Space host
        # patch would wrongly turn multi-Space off.
        for variable in ("NEHA_MAIL_URL", "NEHA_MAIL_TOKEN", "NEHA_MAIL_FROM"):
            self.assertIn(f'name: {variable}\n              value: ""', host)
        # SMTP is the alternative transport to the HTTP gateway; both manifests
        # carry the empty setting an overlay fills in.
        for manifest in (host, base):
            self.assertIn('name: NEHA_SMTP_URL\n              value: ""', manifest)
        self.assertIn('name: NEHA_MULTI_SPACE\n              value: "1"', host)
        self.assertNotIn('NEHA_MULTI_SPACE\n              value: "0"', host)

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
                or (path.suffix not in text_suffixes and not path.name.startswith(("Caddyfile", "Dockerfile")))
            ):
                continue
            text = path.read_text(encoding="utf-8")
            self.assertNotIn("deploy/supervisor", text, path)
            self.assertNotIn("supervisor.py", text, path)
            self.assertNotIn("worker.Dockerfile", text, path)

    def test_space_dockerfile_builds_one_slim_image_per_binary(self) -> None:
        dockerfile = (ROOT / "space.Dockerfile").read_text(encoding="utf-8")
        stages = re.split(r"(?m)^(?=FROM )", dockerfile)
        stage_blocks = [block for block in stages if block.startswith("FROM ")]
        stage_headers = [block.splitlines()[0] for block in stage_blocks]
        self.assertEqual(len(stage_blocks), 9, stage_headers)
        toolchain = tomllib.loads(
            (REPO_ROOT / "rust-toolchain.toml").read_text(encoding="utf-8")
        )["toolchain"]["channel"]
        self.assertEqual(
            stage_headers[:4],
            [
                f"FROM rust:{toolchain}-bookworm AS rust-build-supervisor",
                f"FROM rust:{toolchain}-bookworm AS rust-build-worker",
                f"FROM rust:{toolchain}-bookworm AS rust-build-space",
                f"FROM rust:{toolchain}-bookworm AS rust-build-relay",
            ],
        )
        self.assertEqual(stage_headers[4], "FROM debian:bookworm-slim AS supervisor")
        self.assertEqual(stage_headers[5], "FROM debian:bookworm-slim AS worker")
        self.assertIn(" AS ui-build", stage_headers[6])
        self.assertEqual(stage_headers[7], "FROM debian:bookworm-slim AS space")
        self.assertEqual(stage_headers[8], "FROM debian:bookworm-slim AS relay")

        cargo = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        release_fast = cargo.get("profile", {}).get("release-fast")
        self.assertIsInstance(release_fast, dict, "root Cargo.toml must define [profile.release-fast]")
        self.assertEqual(release_fast.get("inherits"), "release")
        self.assertIs(release_fast.get("lto"), False)

        expected_cargo_mounts = {
            "/usr/local/cargo/registry": "neha-cargo-registry-${TARGETARCH}",
            "/usr/local/cargo/git": "neha-cargo-git-${TARGETARCH}",
            "/src/target": "neha-target-${TARGETARCH}",
        }
        rust_builds = {
            "rust-build-supervisor": (
                "cargo build --locked --profile \"${CARGO_PROFILE}\" "
                "-p neha-supervisor-docker --bin neha-supervisor-docker --features bin",
                'cp "/src/target/${profile_dir}/neha-supervisor-docker" /out/neha-supervisor-docker',
            ),
            "rust-build-worker": (
                "cargo build --locked --profile \"${CARGO_PROFILE}\" "
                "-p neha-computer --bin neha-worker --features daemon",
                'cp "/src/target/${profile_dir}/neha-worker" /out/neha-worker',
            ),
            "rust-build-space": (
                "cargo build --locked --profile \"${CARGO_PROFILE}\" "
                "-p neha-app --bin neha --features postgres",
                'cp "/src/target/${profile_dir}/neha" /out/neha',
            ),
            "rust-build-relay": (
                "cargo build --locked --profile \"${CARGO_PROFILE}\" "
                "-p neha-relay --bin neha-relay --no-default-features --features server",
                'cp "/src/target/${profile_dir}/neha-relay" /out/neha-relay',
            ),
        }
        for stage in stage_blocks[:4]:
            self.assertIn("ARG TARGETARCH", stage)
            self.assertIn("ARG CARGO_PROFILE=release", stage)
            self.assertNotIn("COPY apps", stage)
            mounts = cache_mounts(stage)
            for target, mount_id in expected_cargo_mounts.items():
                self.assertIn(target, mounts)
                self.assertEqual(mounts[target].get("id"), mount_id)
                self.assertEqual(mounts[target].get("sharing"), "locked")
        for index, (name, (cargo_command, copy_command)) in enumerate(rust_builds.items()):
            self.assertIn(name, stage_headers[index])
            self.assertIn(cargo_command, stage_blocks[index])
            self.assertIn(copy_command, stage_blocks[index])

        # Every file outside crates/ embedded by neha-app via include_bytes!/include_str!
        # must be copied into rust-build-space so container builds never drift from Cargo.
        space_build_stage = stage_blocks[2]
        external_include = re.compile(
            r'include_(?:bytes|str)!\s*\(\s*concat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*"/\.\./\.\./([^"]+)"\s*\)\s*\)'
        )
        embedded_paths: set[str] = set()
        for rs_file in (REPO_ROOT / "crates" / "neha-app" / "src").rglob("*.rs"):
            embedded_paths.update(external_include.findall(rs_file.read_text(encoding="utf-8")))
        self.assertTrue(embedded_paths, "expected at least one external embedded asset in neha-app")
        for rel_path in sorted(embedded_paths):
            self.assertTrue((REPO_ROOT / rel_path).is_file(), rel_path)
            self.assertIn(
                f"COPY {rel_path} ./{rel_path}",
                space_build_stage,
                f"rust-build-space must copy {rel_path} embedded by neha-app",
            )

        supervisor_stage = stage_blocks[4]
        self.assertIn(
            "COPY --from=rust-build-supervisor /out/neha-supervisor-docker /usr/local/bin/neha-supervisor-docker",
            supervisor_stage,
        )
        self.assertIn("USER root", supervisor_stage)
        self.assertIn('ENTRYPOINT ["neha-supervisor-docker", "--mode", "standalone"]', supervisor_stage)
        self.assertNotIn("ui-build", supervisor_stage)
        self.assertNotIn("/app/ui", supervisor_stage)

        worker_stage = stage_blocks[5]
        self.assertIn(
            "COPY --from=rust-build-worker /out/neha-worker /usr/local/bin/neha-worker",
            worker_stage,
        )
        self.assertIn("ln -s /usr/local/bin/neha-worker /usr/local/bin/neha", worker_stage)
        self.assertIn('LABEL org.neha.egress-guard="1"', worker_stage)
        self.assertIn("USER 10001:10001", worker_stage)
        self.assertIn('ENTRYPOINT ["neha-worker"]', worker_stage)
        self.assertIn(
            "nftables",
            worker_stage,
            "the auto egress guard runs nft inside the Worker image",
        )
        self.assertNotIn("ui-build", worker_stage)
        self.assertGreater(
            worker_stage.index("COPY --from=rust-build-worker"),
            worker_stage.index("UV_VERSION="),
            "copying the Rust binary must stay after worker OS/uv layers",
        )

        ui_mounts = cache_mounts(stage_blocks[6])
        self.assertIn("/pnpm/store", ui_mounts)
        self.assertEqual(ui_mounts["/pnpm/store"].get("sharing"), "locked")
        self.assertIn(
            "RUN pnpm --config.verify-deps-before-run=false run build",
            stage_blocks[6],
            "ui-build must skip pnpm's pre-run install check so cached layers do not purge node_modules",
        )

        space_stage = stage_blocks[7]
        self.assertIn("COPY --from=rust-build-space /out/neha /usr/local/bin/neha", space_stage)
        self.assertIn("USER 10001:10001", space_stage)
        self.assertIn('ENTRYPOINT ["neha", "serve", "--port", "7337", "--ui", "/app/ui"]', space_stage)

        relay_stage = stage_blocks[8]
        self.assertIn(
            "COPY --from=rust-build-relay /out/neha-relay /usr/local/bin/neha-relay",
            relay_stage,
        )
        self.assertIn("ca-certificates", relay_stage)
        self.assertIn("USER 10001:10001", relay_stage)
        self.assertIn("EXPOSE 8080", relay_stage)
        self.assertNotIn("EXPOSE 8081", relay_stage)
        self.assertIn('ENTRYPOINT ["neha-relay"]', relay_stage)
        self.assertNotIn("ui-build", relay_stage)
        self.assertNotIn("/app/ui", relay_stage)

        k8s_supervisor = (ROOT / "k8s" / "supervisor.Dockerfile").read_text(encoding="utf-8")
        k8s_stage_headers = [
            line for line in k8s_supervisor.splitlines() if line.startswith("FROM ")
        ]
        self.assertEqual(
            k8s_stage_headers,
            [
                f"FROM rust:{toolchain}-bookworm AS rust-build",
                "FROM debian:bookworm-slim",
            ],
        )
        self.assertIn("ARG TARGETARCH", k8s_supervisor)
        self.assertIn("ARG CARGO_PROFILE=release", k8s_supervisor)
        k8s_mounts = cache_mounts(k8s_supervisor)
        for target, mount_id in expected_cargo_mounts.items():
            self.assertIn(target, k8s_mounts)
            self.assertEqual(k8s_mounts[target].get("id"), mount_id)
            self.assertEqual(k8s_mounts[target].get("sharing"), "locked")
        self.assertIn(
            "COPY --from=rust-build /out/neha-supervisor-k8s /usr/local/bin/neha-supervisor-k8s",
            k8s_supervisor,
        )

        bake = (ROOT / "docker-bake.hcl").read_text(encoding="utf-8")
        self.assertRegex(
            bake,
            r'variable "CARGO_PROFILE"\s*\{\s*default\s*=\s*"release-fast"\s*\}',
        )
        self.assertRegex(
            bake,
            r'variable "REGISTRY"\s*\{\s*default\s*=\s*"ghcr\.io/suraciii"\s*\}',
        )
        self.assertRegex(
            bake,
            r'variable "PLATFORMS"\s*\{\s*default\s*=\s*"linux/amd64,linux/arm64"\s*\}',
        )
        self.assertRegex(bake, r'variable "EXTRA_TAGS"\s*\{\s*default\s*=\s*""\s*\}')
        # The registry defaults to the published one; an empty REGISTRY keeps the
        # local, unprefixed image names that deploy/compose.yml builds.
        for image in (
            "neha-space",
            "neha-supervisor",
            "neha-worker",
            "neha-supervisor-k8s",
            "neha-relay",
        ):
            self.assertIn(
                f'REGISTRY == "" ? "{image}:${{TAG}}" : "${{REGISTRY}}/{image}:${{TAG}}"',
                bake,
            )
            self.assertIn(f'"{image}:${{tag}}"', bake)
        for expected in (
            'targets = ["space", "supervisor", "worker"]',
            'targets = ["space", "worker", "supervisor-k8s"]',
            'targets = ["space", "supervisor", "worker", "supervisor-k8s", "relay"]',
            'dockerfile = "deploy/space.Dockerfile"',
            'dockerfile = "deploy/k8s/supervisor.Dockerfile"',
        ):
            self.assertIn(expected, bake)
        self.assertRegex(bake, r'target "relay"\s*\{')
        # The relay joins the release graph only: default and k8s stay the
        # same Space stack.
        for group, targets in (
            ("default", 'targets = ["space", "supervisor", "worker"]'),
            ("k8s", 'targets = ["space", "worker", "supervisor-k8s"]'),
        ):
            pattern = rf'group "{group}"\s*\{{\s*{re.escape(targets)}\s*\}}'
            self.assertRegex(bake, pattern)

    def test_relay_compose_and_caddy_use_on_demand_tls(self) -> None:
        relay_root = ROOT / "relay"
        caddyfile = (relay_root / "Caddyfile").read_text(encoding="utf-8")
        self.assertIn("on_demand_tls {", caddyfile)
        self.assertIn("ask http://relay:8081/internal/allow-tls", caddyfile)
        self.assertIn("{$NEHA_RELAY_DOMAIN} {", caddyfile)
        self.assertIn("tls {\n\t\ton_demand\n\t}", caddyfile)
        self.assertIn("reverse_proxy relay:8080", caddyfile)

        compose = (relay_root / "compose.yml").read_text(encoding="utf-8")
        caddy = service_block(compose, "caddy")
        relay = service_block(compose, "relay")
        self.assertIn("name: neha-relay", compose)

        self.assertIn("image: caddy:2.10-alpine", caddy)
        self.assertIn("- \"80:80\"", caddy)
        self.assertIn("- \"443:443\"", caddy)
        self.assertIn("- \"443:443/udp\"", caddy)
        self.assertIn("./Caddyfile:/etc/caddy/Caddyfile:ro", caddy)
        self.assertIn(
            "NEHA_RELAY_DOMAIN: ${NEHA_RELAY_DOMAIN:?set NEHA_RELAY_DOMAIN in .env}",
            caddy,
        )
        self.assertIn(
            "image: ghcr.io/suraciii/neha-relay:${NEHA_RELAY_IMAGE_TAG:-latest}",
            relay,
        )
        self.assertIn(
            "NEHA_RELAY_DOMAIN: ${NEHA_RELAY_DOMAIN:?set NEHA_RELAY_DOMAIN in .env}",
            relay,
        )
        self.assertIn("NEHA_RELAY_TOKEN: ${NEHA_RELAY_TOKEN:-}", relay)
        self.assertIn("NEHA_RELAY_TOKENS_FILE: ${NEHA_RELAY_TOKENS_FILE:-}", relay)
        self.assertIn('NEHA_RELAY_TRUST_PROXY: "true"', relay)
        self.assertIn("NEHA_RELAY_INTERNAL_LISTEN: 0.0.0.0:8081", relay)
        # Caddy is the only public listener; the relay and its TLS ask
        # listener stay off the host ports.
        self.assertNotIn("ports:", relay)
        self.assertNotIn("8080", relay.split("NEHA_RELAY_INTERNAL_LISTEN")[0])
        self.assertNotIn("8081:8081", compose)
        self.assertNotIn("8080:8080", compose)
        self.assertNotIn("internal: true", compose)
        # Multi-user tokens live in a mounted directory: a single-file bind
        # mount hides atomic replacements from the relay's mtime reload and
        # makes Docker create a directory when the file is missing.
        self.assertIn("./config:/etc/neha-relay:ro", compose)
        self.assertNotIn("./tokens.toml", compose)
        self.assertIn(
            "NEHA_RELAY_TOKENS_FILE=/etc/neha-relay/tokens.toml", relay
        )
        self.assertIn("UID 10001", relay)
        self.assertIn("NEHA_RELAY_IMAGE_TAG=beta", compose)

        env = (relay_root / ".env.example").read_text(encoding="utf-8")
        self.assertIn("NEHA_RELAY_DOMAIN=relay.example.com", env)
        self.assertIn("NEHA_RELAY_TOKEN=\n", env)
        self.assertNotIn("change-me", env)
        self.assertIn("openssl rand", env)
        self.assertIn("NEHA_RELAY_TOKENS_FILE=", env)
        self.assertIn("NEHA_RELAY_TOKENS_FILE=/etc/neha-relay/tokens.toml", env)
        self.assertIn("NEHA_RELAY_IMAGE_TAG=beta", env)
        self.assertIn("./config", env)
        self.assertIn("UID 10001", env)
        self.assertNotIn("./tokens.toml", env)

    def test_worker_office_python_is_hash_locked_and_cjk_fonts_render(self) -> None:
        dockerfile = (ROOT / "space.Dockerfile").read_text(encoding="utf-8")
        worker_stage = [block for block in re.split(r"(?m)^(?=FROM )", dockerfile) if block.startswith("FROM ")][5]
        requirements = (ROOT / "office-requirements.txt").read_text(encoding="utf-8")

        self.assertIn("COPY deploy/office-requirements.txt /tmp/office-requirements.txt", worker_stage)
        self.assertIn("--require-hashes -r /tmp/office-requirements.txt", worker_stage)
        self.assertNotIn('"python-pptx==1.0.2"', worker_stage)
        self.assertIn("python3-pandas", worker_stage)
        self.assertIn("openpyxl, pandas, pypdf", worker_stage)
        for package in ("lxml", "pillow", "python-pptx", "typing-extensions", "xlsxwriter"):
            self.assertRegex(requirements, rf"(?m)^{package}==\S+ \\")
        self.assertIn("--only-binary :all:", requirements)
        self.assertGreaterEqual(requirements.count("--hash=sha256:"), 200)

        for fact in (
            "fonts-wqy-zenhei",
            "fonts-noto-cjk",
            "poppler-data",
            "WenQuanYi Zen Hei",
            "font.sans-serif: WenQuanYi Zen Hei, DejaVu Sans",
            "axes.unicode_minus: False",
            "<cachedir>/tmp/fontconfig</cachedir>",
            "UniGB-UCS2-H",
            "rm -rf /tmp/matplotlib /tmp/fontconfig",
        ):
            self.assertIn(fact, worker_stage)

    def test_worker_image_installs_pinned_gh_cli_before_copying_the_worker(self) -> None:
        dockerfile = (ROOT / "space.Dockerfile").read_text(encoding="utf-8")
        worker_stage = [
            block for block in re.split(r"(?m)^(?=FROM )", dockerfile) if block.startswith("FROM ")
        ][5]

        self.assertIn("ARG GH_VERSION=", worker_stage)
        self.assertIn("sha256sum -c -", worker_stage)
        self.assertIn("/usr/local/bin/gh", worker_stage)
        self.assertIn(
            "https://github.com/cli/cli/releases/download/v${GH_VERSION}/"
            "gh_${GH_VERSION}_linux_${gh_arch}.tar.gz",
            worker_stage,
            "gh must come from the pinned official release archive",
        )
        self.assertRegex(worker_stage, r"amd64\) gh_arch=amd64; gh_sha=[0-9a-f]{64} ")
        self.assertRegex(worker_stage, r"arm64\) gh_arch=arm64; gh_sha=[0-9a-f]{64} ")
        self.assertIn("gh --version", worker_stage)

        gh_layer = worker_stage.index("ARG GH_VERSION=")
        self.assertGreater(
            gh_layer,
            worker_stage.index("ARG HIMALAYA_VERSION="),
            "the gh CLI layer follows the himalaya layer",
        )
        self.assertLess(
            gh_layer,
            worker_stage.index("COPY --from=rust-build-worker"),
            "the gh CLI layer must stay before the Rust worker binary is copied",
        )

    def test_ui_build_copies_patched_dependencies_before_install(self) -> None:
        dockerfile = (ROOT / "space.Dockerfile").read_text(encoding="utf-8")
        ui_build = [
            block
            for block in re.split(r"(?m)^(?=FROM )", dockerfile)
            if block.startswith("FROM ") and " AS ui-build" in block.splitlines()[0]
        ]
        self.assertEqual(len(ui_build), 1, "space.Dockerfile must have one ui-build stage")
        workspace = (REPO_ROOT / "ui" / "pnpm-workspace.yaml").read_text(encoding="utf-8")
        patch_paths = re.findall(r'":\s*(patches/\S+)', workspace)
        self.assertTrue(patch_paths, "ui/pnpm-workspace.yaml must declare its patched dependencies")
        for relative in patch_paths:
            self.assertTrue((REPO_ROOT / "ui" / relative).is_file(), relative)
        install = ui_build[0].index("pnpm install --frozen-lockfile")
        self.assertIn(
            "COPY ui/patches ./patches",
            ui_build[0][:install],
            "ui-build must copy ui/patches before pnpm install reads patchedDependencies",
        )

    def test_compose_pulls_published_images_and_preserves_the_r1_contract(self) -> None:
        compose = (ROOT / "compose.yml").read_text(encoding="utf-8")
        postgres = service_block(compose, "postgres")
        space = service_block(compose, "space")
        supervisor = service_block(compose, "supervisor")
        self.assertIn("image: postgres:17-alpine", postgres)
        self.assertIn("POSTGRES_DB: ${NEHA_POSTGRES_DB:-neha}", postgres)
        self.assertIn("POSTGRES_USER: ${NEHA_POSTGRES_OWNER_USER:-neha_owner}", postgres)
        self.assertIn(
            "POSTGRES_PASSWORD: ${NEHA_POSTGRES_PASSWORD:?set NEHA_POSTGRES_PASSWORD in .env}",
            postgres,
        )
        self.assertIn("- postgres_data:/var/lib/postgresql/data", postgres)
        self.assertIn("- ./postgres-init:/docker-entrypoint-initdb.d:ro", postgres)
        self.assertIn("- database", postgres)
        self.assertNotIn("- internal", postgres)
        self.assertNotIn("- workers", postgres)
        self.assertTrue((ROOT / "postgres-init" / "01-neha-roles.sh").is_file())
        self.assertIn("NEHA_DATABASE_URL:", space)
        self.assertIn("NEHA_PG_INIT_DATABASE_URL:", space)
        self.assertIn("NEHA_PG_RUNTIME_ROLE: ${NEHA_PG_RUNTIME_ROLE:-neha_runtime}", space)
        self.assertIn("- database", space)
        self.assertIn(
            "image: ${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-space:${NEHA_IMAGE_TAG:-latest}",
            space,
        )
        self.assertIn(
            "image: ${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-supervisor:${NEHA_IMAGE_TAG:-latest}",
            supervisor,
        )
        # The worker image follows the same registry and tag unless overridden.
        for block in (space, supervisor):
            self.assertIn(
                "NEHA_WORKER_IMAGE: ${NEHA_WORKER_IMAGE:-${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-latest}}",
                block,
            )
        self.assertNotIn("\n    build:", space, "the base stack pulls published images")
        self.assertNotIn("\n    build:", supervisor)

        self.assertNotIn("./supervisor", supervisor)
        self.assertNotIn("python3", supervisor)
        self.assertNotIn("\n    ports:", supervisor)
        for expected in (
            "NEHA_SUPERVISOR_TOKEN: ${NEHA_SUPERVISOR_TOKEN:?set NEHA_SUPERVISOR_TOKEN in .env}",
            "NEHA_WORKER_INTERNAL_NETWORK: neha-internal",
            "NEHA_WORKER_PUBLIC_NETWORK: neha-workers",
            "NEHA_HOST_DATA_DIR: ${NEHA_HOST_DATA_DIR:-}",
            "NEHA_CONTAINER_WORKSPACES_DIR: /workspaces",
            "NEHA_CONTAINER_SPACES_DIR: /spaces",
            "NEHA_SPACE_URL: http://space:7337",
            "NEHA_PUBLIC_HOST: ${NEHA_DOMAIN:?set NEHA_DOMAIN in .env}",
            "NEHA_WORKER_EGRESS: ${NEHA_WORKER_EGRESS:-auto}",
            "NEHA_WORKER_PULL_MISSING: ${NEHA_WORKER_PULL_MISSING:-true}",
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
        ):
            self.assertIn(expected, supervisor)
        self.assertNotIn(
            "- workers",
            supervisor,
            "the Supervisor manages Workers through the Docker socket and never connects to one",
        )
        # R1 keeps Docker DNS inside the Space's internal subnet range.
        self.assertIn("ip_range: 172.28.0.0/25", compose)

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

    def test_compose_dev_override_keeps_source_builds(self) -> None:
        dev = (ROOT / "compose.dev.yml").read_text(encoding="utf-8")
        space = service_block(dev, "space")
        supervisor = service_block(dev, "supervisor")
        self.assertIn("image: neha-space:dev", space)
        self.assertIn("image: neha-supervisor:dev", supervisor)
        for block in (space, supervisor):
            self.assertIn("build:", block)
            self.assertIn("dockerfile: deploy/space.Dockerfile", block)
            self.assertIn("CARGO_PROFILE: ${CARGO_PROFILE:-release-fast}", block)
            self.assertIn(
                "NEHA_WORKER_IMAGE: ${NEHA_WORKER_IMAGE:-neha-worker:dev}", block
            )
        self.assertIn("target: supervisor", supervisor)

    def test_compose_external_proxy_override_disables_bundled_caddy(self) -> None:
        external = (ROOT / "compose.external-proxy.yml").read_text(encoding="utf-8")
        caddy = service_block(external, "caddy")
        space = service_block(external, "space")
        self.assertIn("profiles:", caddy)
        self.assertIn("- bundled-caddy", caddy)
        self.assertIn("depends_on: !override", space)
        self.assertNotIn("caddy:", space)
        self.assertIn('"127.0.0.1:${NEHA_LISTEN_PORT:-7337}:7337"', space)
        self.assertIn("NEHA_TRUSTED_PROXIES: ${NEHA_TRUSTED_PROXIES:?", space)

        env = (ROOT / ".env.example").read_text(encoding="utf-8")
        self.assertIn("NEHA_POSTGRES_PASSWORD=", env)
        self.assertIn("NEHA_IMAGE_REGISTRY=ghcr.io/suraciii", env)
        # The first public preview has no :latest release; the example points
        # at the Beta channel until a Stable exists.
        self.assertIn("NEHA_IMAGE_TAG=beta", env)
        self.assertIn("NEHA_WORKER_PULL_MISSING=true", env)
        self.assertIn("on demand", env)
        # A wrong host path silently creates an empty Docker directory, so the
        # example leaves it empty and explains the path instead of shipping a
        # plausible-looking /srv/neha/data that may not be deploy/data.
        self.assertIn("NEHA_HOST_DATA_DIR=", env)
        self.assertIn('cd deploy && echo "$(pwd)/data"', env)
        self.assertNotIn("NEHA_HOST_DATA_DIR=/srv/neha/data\n", env)
        self.assertIn("beta", env)
        self.assertIn("never moves it back", env)

class ReleaseWorkflowTests(unittest.TestCase):
    def setUp(self) -> None:
        self.workflow = (REPO_ROOT / ".github" / "workflows" / "release.yml").read_text(
            encoding="utf-8"
        )

    def test_one_tag_drives_stable_and_beta_releases(self) -> None:
        self.assertIn("'v[0-9]+.[0-9]+.[0-9]+'", self.workflow)
        self.assertIn("'v[0-9]+.[0-9]+.[0-9]+-beta.[0-9]+'", self.workflow)
        self.assertIn("whose draft release to rebuild", self.workflow)
        self.assertIn('--prerelease="$PRERELEASE"', self.workflow)
        self.assertIn("isPrerelease", self.workflow)
        # A rebuilt old Beta must not move :beta backwards.
        self.assertIn("--include-prerelease", self.workflow)

    def test_linux_and_container_assets_are_built_before_publish(self) -> None:
        for job in (
            "  linux:\n",
            "  linux-arm64:\n",
            "  containers:\n",
            "  android:\n",
            "  windows:\n",
            "  macos-arm64:\n",
            "  macos-x64:\n",
        ):
            self.assertIn(job, self.workflow)
        self.assertIn(
            "needs: [validate, windows, macos-arm64, macos-x64, linux, linux-arm64, android, containers]",
            self.workflow,
        )
        self.assertIn("merge-mac-manifest.mjs", self.workflow)
        self.assertIn('f"Neha-{version}-mac-arm64.dmg"', self.workflow)
        self.assertIn('f"Neha-{version}-mac-x64.dmg"', self.workflow)
        self.assertIn('"latest-mac.yml"', self.workflow)
        # The smoke drives the tarball that will be uploaded, unpacked from
        # dist/, never the source tree's target/release binary.
        self.assertIn('tar -C "$install_root" -xzf "dist/${artifact}"', self.workflow)
        self.assertIn('NEHA_SMOKE_BINARY="$install_root/${directory}/neha"', self.workflow)
        self.assertIn('NEHA_SMOKE_UI="$install_root/${directory}/ui"', self.workflow)
        self.assertNotIn("NEHA_SMOKE_BINARY: target/release/neha", self.workflow)
        self.assertNotIn("NEHA_SMOKE_UI: ui/dist", self.workflow)
        self.assertIn("neha-v${VERSION}-linux-x86_64.tar.gz", self.workflow)
        self.assertIn("neha-v${VERSION}-linux-aarch64.tar.gz", self.workflow)
        self.assertIn("neha-relay-v${VERSION}-linux-x86_64.tar.gz", self.workflow)
        self.assertIn("neha-relay-v${VERSION}-linux-aarch64.tar.gz", self.workflow)
        self.assertIn(
            "f\"neha-v{version}-linux-x86_64.tar.gz\"", self.workflow
        )
        self.assertIn(
            "f\"neha-v{version}-linux-x86_64.tar.gz.sha256\"", self.workflow
        )
        self.assertIn(
            "f\"neha-v{version}-linux-aarch64.tar.gz\"", self.workflow
        )
        self.assertIn(
            "f\"neha-v{version}-linux-aarch64.tar.gz.sha256\"", self.workflow
        )
        self.assertIn(
            "f\"neha-relay-v{version}-linux-x86_64.tar.gz\"", self.workflow
        )
        self.assertIn(
            "f\"neha-relay-v{version}-linux-x86_64.tar.gz.sha256\"", self.workflow
        )
        self.assertIn(
            "f\"neha-relay-v{version}-linux-aarch64.tar.gz\"", self.workflow
        )
        self.assertIn(
            "f\"neha-relay-v{version}-linux-aarch64.tar.gz.sha256\"", self.workflow
        )
        self.assertIn("scripts/e2e/smoke.mjs", self.workflow)
        self.assertIn("bubblewrap", self.workflow)
        self.assertIn(
            "kernel.apparmor_restrict_unprivileged_userns=0", self.workflow
        )
        self.assertIn(
            "for image in neha-worker neha-space neha-supervisor neha-supervisor-k8s neha-relay; do",
            self.workflow,
        )
        self.assertEqual(
            self.workflow.count(
                "for image in neha-worker neha-space neha-supervisor neha-supervisor-k8s neha-relay; do"
            ),
            2,
            "the merge and verify loops must both cover neha-relay",
        )
        self.assertIn('ghcr.io/suraciii/${image}:${VERSION}', self.workflow)
        self.assertIn("docker/bake-action@", self.workflow)
        self.assertIn("deploy/docker-bake.hcl", self.workflow)
        self.assertIn("targets: release", self.workflow)
        bake = (ROOT / "docker-bake.hcl").read_text(encoding="utf-8")
        release_group = re.search(
            r'group "release"\s*\{\s*targets = \[(.*?)\]\s*\}', bake, re.DOTALL
        )
        self.assertIsNotNone(release_group, "the release group must exist")
        for target in ("space", "supervisor", "worker", "supervisor-k8s", "relay"):
            self.assertIn(f'"{target}"', release_group.group(1))

    def test_linux_binaries_are_attested_and_uploaded_for_both_architectures(
        self,
    ) -> None:
        neha_build = "cargo build --locked --release -p neha-app --bin neha"
        relay_build = (
            "cargo build --locked --release -p neha-relay --bin neha-relay "
            "--no-default-features --features server"
        )
        linux = workflow_job(self.workflow, "linux")
        arm64 = workflow_job(self.workflow, "linux-arm64")

        self.assertIn("runs-on: ubuntu-24.04-arm", arm64)
        self.assertIn(neha_build, arm64)
        self.assertIn(neha_build, linux)
        self.assertIn(relay_build, arm64)
        self.assertIn(relay_build, linux)
        self.assertIn("pnpm --dir ui build", arm64)
        self.assertIn('cp -R ui/dist "dist/${directory}/ui"', arm64)

        for job, arch in ((linux, "x86_64"), (arm64, "aarch64")):
            self.assertIn(
                f'directory="neha-${{VERSION}}-linux-{arch}"', job
            )
            self.assertIn(
                f'artifact="neha-v${{VERSION}}-linux-{arch}.tar.gz"', job
            )
            self.assertIn(
                'install -m 0755 target/release/neha "dist/${directory}/neha"',
                job,
            )
            self.assertIn(
                f"subject-path: dist/neha-v${{{{ needs.validate.outputs.version }}}}-linux-{arch}.tar.gz",
                job,
            )
            self.assertIn(
                f'"dist/neha-v${{VERSION}}-linux-{arch}.tar.gz"', job
            )
            self.assertIn(
                f'"dist/neha-v${{VERSION}}-linux-{arch}.tar.gz.sha256"', job
            )
            self.assertIn(
                f'directory="neha-relay-${{VERSION}}-linux-{arch}"', job
            )
            self.assertIn(
                f'artifact="neha-relay-v${{VERSION}}-linux-{arch}.tar.gz"', job
            )
            self.assertIn(
                'install -m 0755 target/release/neha-relay "dist/${directory}/neha-relay"',
                job,
            )
            self.assertIn(
                '(cd dist && sha256sum "${artifact}" > "${artifact}.sha256")', job
            )
            self.assertIn(
                "actions/attest-build-provenance@4d101475d8b20a2381f78447822ac1eab6504dd8",
                job,
            )
            self.assertIn(
                f"subject-path: dist/neha-relay-v${{{{ needs.validate.outputs.version }}}}-linux-{arch}.tar.gz",
                job,
            )
            self.assertIn(
                f'"dist/neha-relay-v${{VERSION}}-linux-{arch}.tar.gz"', job
            )
            self.assertIn(
                f'"dist/neha-relay-v${{VERSION}}-linux-{arch}.tar.gz.sha256"', job
            )
            self.assertIn("gh release upload", job)
        # Browser Playwright smoke runs on x86_64 only; arm64 ships the binary
        # and UI archive without launching Chromium.
        self.assertNotIn("scripts/e2e/smoke.mjs", arm64)

    def test_containers_build_on_native_architectures_and_merge_manifests(self) -> None:
        containers = workflow_job(self.workflow, "containers")
        amd64 = workflow_job(self.workflow, "containers-amd64")
        arm64 = workflow_job(self.workflow, "containers-arm64")

        # One native runner per architecture replaces the QEMU build.
        self.assertIn("runs-on: ubuntu-24.04", amd64)
        self.assertIn("runs-on: ubuntu-24.04-arm", arm64)
        self.assertIn("PLATFORMS: linux/amd64", amd64)
        self.assertIn("PLATFORMS: linux/arm64", arm64)
        self.assertNotIn("docker/setup-qemu-action", self.workflow)

        # Release images use the same optimized profile as the Linux tarball.
        self.assertIn("CARGO_PROFILE: release", amd64)
        self.assertIn("CARGO_PROFILE: release", arm64)

        # The merged manifest owns the immutable and channel tags.
        self.assertIn(
            "needs: [validate, containers-amd64, containers-arm64]", containers
        )
        self.assertIn("docker buildx imagetools create", containers)
        self.assertIn(
            "ghcr.io/suraciii/${image}:${VERSION}-amd64", containers
        )
        self.assertIn(
            "ghcr.io/suraciii/${image}:${VERSION}-arm64", containers
        )
        self.assertIn("--format '{{json .Manifest}}'", containers)
        # Registry provenance is not a GitHub artifact attestation; these
        # permissions are unused here and zizmor rejects them.
        self.assertNotIn("id-token: write", containers)
        self.assertNotIn("attestations: write", containers)

    def test_an_attested_job_never_adds_a_mutable_rust_cache(self) -> None:
        # zizmor runs in CI; a cache action in an attestation job is the exact
        # regression the release plan forbids.
        self.assertNotIn("Swatinem/rust-cache", self.workflow)
        self.assertIn("actions/attest-build-provenance@", self.workflow)

    def test_release_profile_owns_symbol_stripping(self) -> None:
        manifest = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        profiles = manifest["profile"]
        self.assertEqual(profiles["release"].get("strip"), "symbols")
        self.assertEqual(profiles["release-fast"].get("inherits"), "release")
        self.assertNotIn("strip", profiles["release-fast"])
        # Workflow jobs inherit stripping from Cargo.toml rather than
        # scattering per-job overrides that container builds can miss.
        self.assertNotIn("CARGO_PROFILE_RELEASE_STRIP", self.workflow)
        nightly = (REPO_ROOT / ".github" / "workflows" / "nightly.yml").read_text(
            encoding="utf-8"
        )
        self.assertNotIn("CARGO_PROFILE_RELEASE_STRIP", nightly)
        self.assertNotIn("CARGO_PROFILE_RELEASE_FAST_STRIP", nightly)

    def test_installer_smoke_reads_current_browser_url_labels(self) -> None:
        # `neha serve` prints `Local browser: <origin>` under dual-origin local
        # mode and `Open in a browser: <origin>` otherwise; installer smokes
        # must accept both so a default label change cannot break Nightly or
        # Release packaging.
        nightly = (REPO_ROOT / ".github" / "workflows" / "nightly.yml").read_text(
            encoding="utf-8"
        )
        for name, text in (("release.yml", self.workflow), ("nightly.yml", nightly)):
            self.assertNotIn(
                '"Open in a browser:',
                text,
                f"{name} must also match 'Local browser:' from neha serve",
            )
            self.assertNotIn(
                "/Open in a browser:",
                text,
                f"{name} must also match 'Local browser:' from neha serve",
            )
            self.assertIn(
                "(?:Local browser|Open in a browser): (https?://\\S+)",
                text,
                f"{name} Windows smoke must accept Local browser and Open in a browser",
            )
        self.assertIn(
            "/(Local browser|Open in a browser): https?:\\/\\//",
            nightly,
            "nightly.yml macOS smoke must accept Local browser and Open in a browser",
        )


class NightlyWorkflowTests(unittest.TestCase):
    def setUp(self) -> None:
        self.workflow = (REPO_ROOT / ".github" / "workflows" / "nightly.yml").read_text(
            encoding="utf-8"
        )

    def test_nightly_publishes_dual_arch_containers_and_linux_archives(self) -> None:
        for job in (
            "  changes:\n",
            "  installer:\n",
            "  macos:\n",
            "  macos-intel:\n",
            "  android:\n",
            "  linux-amd64:\n",
            "  linux-arm64:\n",
            "  containers-amd64:\n",
            "  containers-arm64:\n",
            "  containers:\n",
        ):
            self.assertIn(job, self.workflow)

        # User-facing nightly workflow artifacts keep a short 5-day retention.
        self.assertNotIn("retention-days: 14", self.workflow)
        self.assertEqual(self.workflow.count("retention-days: 5"), 5)

        changes = workflow_job(self.workflow, "changes")
        self.assertIn("python3 scripts/android_release.py nightly", changes)
        self.assertIn("image_tag=nightly-${date_utc}-g${short_sha}", changes)

        amd64 = workflow_job(self.workflow, "containers-amd64")
        arm64 = workflow_job(self.workflow, "containers-arm64")
        merge = workflow_job(self.workflow, "containers")

        self.assertIn("runs-on: ubuntu-24.04", amd64)
        self.assertIn("runs-on: ubuntu-24.04-arm", arm64)
        self.assertNotIn("docker/setup-qemu-action", self.workflow)
        self.assertNotIn("type=gha", self.workflow)

        for job, arch in ((amd64, "amd64"), (arm64, "arm64")):
            self.assertIn("CARGO_PROFILE: release-fast", job)
            self.assertIn("NEHA_RELEASE_CHANNEL: dev", job)
            self.assertIn(f"PLATFORMS: linux/{arch}", job)
            self.assertIn("*.output=type=image,push-by-digest=true,name-canonical=true,push=true", job)
            for target in ("space", "supervisor", "worker", "supervisor-k8s", "relay"):
                # BuildKit refuses push-by-digest=true when a target tag carries `:tag`.
                self.assertIn(f"{target}.tags=ghcr.io/suraciii/neha-{target}\n", job)
                self.assertIn(
                    f"{target}.cache-from=type=registry,ref=ghcr.io/suraciii/neha-buildcache:nightly-{target}-{arch}",
                    job,
                )
                self.assertIn(
                    f"{target}.cache-to=type=registry,ref=ghcr.io/suraciii/neha-buildcache:nightly-{target}-{arch},mode=max,oci-mediatypes=true,image-manifest=true",
                    job,
                )

        # Smoke checks verify all five container binaries natively on both architectures
        # before publishing :nightly.
        for job in (amd64, arm64):
            for marker in (
                'org.neha.egress-guard',
                '--entrypoint neha "$space_ref" --version',
                '--entrypoint neha-supervisor-docker "$supervisor_ref" --version',
                '--entrypoint neha-worker "$worker_ref" --version',
                '--entrypoint neha-relay "$relay_ref" --version',
                'neha-supervisor-k8s:',
            ):
                self.assertIn(marker, job)

        macos = workflow_job(self.workflow, "macos")
        self.assertIn("apps/desktop/dist/latest-mac.yml", macos)
        upload_match = re.search(
            r"- name: Upload the installer\n(.*?)(?=\n      - name:|\Z)",
            macos,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(upload_match)
        assert upload_match is not None
        upload_block = upload_match.group(1)
        self.assertIn("path: apps/desktop/dist/Neha-*-mac-arm64.dmg", upload_block)
        self.assertNotIn(".zip", upload_block)

        android = workflow_job(self.workflow, "android")
        self.assertIn("NEHA_ANDROID_VERSION_NAME: ${{ needs.changes.outputs.version }}", android)
        self.assertIn("NEHA_ANDROID_VERSION_CODE: ${{ needs.changes.outputs.version_code }}", android)

        self.assertIn("needs: [changes, containers-amd64, containers-arm64]", merge)
        self.assertIn('-t "ghcr.io/suraciii/${image}:nightly"', merge)
        self.assertIn('-t "ghcr.io/suraciii/${image}:${IMAGE_TAG}"', merge)
        self.assertIn("python3 deploy/prune_nightly_images.py", merge)
        self.assertIn("--best-effort", merge)
        self.assertNotIn("id-token: write", merge)
        self.assertNotIn("attestations: write", merge)


if __name__ == "__main__":
    unittest.main()
