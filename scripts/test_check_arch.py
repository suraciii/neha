#!/usr/bin/env python3
"""Self-check for scripts/check_arch.py.

Each synthetic fixture introduces real architectural regressions (or stale
ratchet entries) and proves check_arch.py catches them while accurately
handling Rust comments, strings, char literals, attributes, and #[cfg(...)].
"""

from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_arch  # noqa: E402

CHECKER = Path(__file__).resolve().with_name("check_arch.py")


def run_checks(
    root: Path,
    allowlist: frozenset[tuple[str, str]] = frozenset(),
    layer_allowlist: frozenset[tuple[str, str]] = frozenset(),
    **kwargs: object,
) -> list[str]:
    """Run the checker on a synthetic repo without the real-world IO allowlist."""
    kwargs.setdefault("domain_io_allowlist", frozenset())
    kwargs.setdefault("event_read_allowlist", frozenset())
    kwargs.setdefault("command_domain_allowlist", frozenset())
    return check_arch.run_checks(root, allowlist, layer_allowlist, **kwargs)


def write(root: Path, relative: str, content: str) -> None:
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def clean_repo(root: Path) -> None:
    write(
        root,
        "crates/neha/Cargo.toml",
        '[package]\nname = "neha"\n'
        '[package.metadata.arch]\nlayer = "domain"\n'
        '[dependencies]\nserde = "1"\n',
    )
    write(
        root,
        "crates/neha-space/Cargo.toml",
        '[package]\nname = "neha-space"\n'
        '[package.metadata.arch]\nlayer = "app"\n'
        '[dependencies]\nneha = { path = "../neha" }\n',
    )
    write(
        root,
        "crates/neha-space/src/lib.rs",
        "// Tier 1 (base)\nmod store;\n\n"
        "// Tier 2 (subsystems)\nmod billing;\nmod channel;\nmod ssh;\nmod workers;\n\n"
        "// Tier 3 (app)\nmod commands;\nmod board;\nmod vault;\nmod server;\nmod space;\n",
    )
    write(root, "crates/neha-space/src/store.rs", "pub fn ok() {}\n")
    write(root, "crates/neha-space/src/billing.rs", "use crate::store;\n")
    write(root, "crates/neha-space/src/channel.rs", "use crate::store;\n")
    write(root, "crates/neha-space/src/ssh.rs", "use crate::store;\n")
    write(root, "crates/neha-space/src/workers.rs", "use crate::billing;\n")
    write(root, "crates/neha-space/src/vault.rs", "use crate::store;\nuse crate::ssh;\n")
    write(root, "crates/neha-space/src/board.rs", "use crate::store;\n")
    write(root, "crates/neha-space/src/commands.rs", "use crate::board;\nuse crate::vault;\n")
    write(
        root,
        "crates/neha-host/src/control_plane/mod.rs",
        "pub fn ok() {}\n#[cfg(test)]\nmod tests;\n",
    )
    write(
        root,
        "crates/neha-host/src/control_plane/tests.rs",
        "use crate::runtime::DeploymentRuntime;\n",
    )
    for relative in check_arch.NEHA_APP_REQUEST_FILES:
        write(root, relative, "pub fn ok() {}\n")
    write(root, "crates/neha-computer-daemon/src/daemon/mod.rs", "pub fn ok() {}\n")
    write(root, "apps/desktop/src/main.js", "// clean\n")
    write(root, "apps/android/android/app/src/main/java/ai/neha/android/Ok.java", "class Ok {}\n")


def write_allowlisted_domain_tokens(root: Path) -> None:
    """Materialize every real DOMAIN_IO_ALLOWLIST key for the CLI smoke test."""
    snippets = {
        "std::env": 'pub fn legacy() { let _ = std::env::var_os("NEHA_TEST"); }\n',
        "std::fs": 'pub fn legacy() { let _ = std::fs::metadata("x"); }\n',
        "std::process": (
            "pub fn legacy() -> usize { std::mem::size_of::<std::process::ExitStatus>() }\n"
        ),
        "SystemTime::now": (
            "pub fn legacy() -> std::time::SystemTime { std::time::SystemTime::now() }\n"
        ),
        "Instant::now": (
            "pub fn legacy() -> std::time::Instant { std::time::Instant::now() }\n"
        ),
    }
    files: dict[str, list[str]] = {}
    for crate, token, relative in sorted(check_arch.DOMAIN_IO_ALLOWLIST):
        manifest = root / "crates" / crate / "Cargo.toml"
        if not manifest.exists():
            write(
                root,
                f"crates/{crate}/Cargo.toml",
                f'[package]\nname = "{crate}"\n'
                '[package.metadata.arch]\nlayer = "domain"\n',
            )
        files.setdefault(relative, []).append(token)
    for relative, tokens in files.items():
        write(root, relative, "".join(snippets[token] for token in tokens))


def test_clean_repo_and_ignores_tests_comments_strings() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/src/ssh.rs",
            '// crate::vault::secret()\n'
            '// neha_vault::secret()\n'
            '/* crate::board::x */\n'
            '/* neha_vault::VaultSelection */\n'
            '#[deprecated(note = "use crate::commands::foo]bar")]\n'
            'pub const MSG: &str = "crate::commands::foo";\n'
            'pub const VAULT_PATH: &str = "neha_vault::VaultSelection";\n'
            'pub const RAW: &str = r#"crate::vault::bar"#;\n'
            '#[cfg(test)]\n'
            'mod inline_tests {\n'
            '    use crate::vault;\n'
            '    use crate::commands;\n'
            '    use neha_vault::VaultSelection;\n'
            '}\n'
            '#[cfg(all(test, feature = "test-support"))]\n'
            'mod contract;\n',
        )
        write(
            root,
            "crates/neha-space/src/ssh/contract.rs",
            "use crate::commands;\nuse crate::vault;\nuse neha_vault::VaultSelection;\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        assert problems == [], problems


def test_cfg_test_field_never_blanks_following_production_code() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        # Comma-terminated and trailing-no-comma #[cfg(test)] struct fields must
        # NOT swallow subsequent production impl blocks.
        write(
            root,
            "crates/neha-space/src/store.rs",
            "pub struct S {\n"
            "    pub a: usize,\n"
            "    #[cfg(test)]\n"
            "    pub test_only: usize,\n"
            '    #[cfg(feature = "test-support")]\n'
            "    pub last_field: usize\n"
            "}\n"
            "impl S {\n"
            "    pub fn prod_bad() { let _ = crate::commands::x; }\n"
            "}\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert "Tier 1 `store` must not depend upward on Tier 3 `commands`" in joined, joined


def test_multiline_nested_groups_mod_rs_super_and_char_literals() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        (root / "crates/neha-space/src/workers.rs").unlink()
        write(
            root,
            "crates/neha-space/src/workers/mod.rs",
            "use crate::{\n"
            "    store::{ok},\n"
            "    commands::run,\n"
            "};\n"
            "use super::{board, store};\n"
            "pub fn quote_check(c: char) -> bool {\n"
            "    let q = matches!(c, '\\'' | '\"');\n"
            "    let _ = super::commands::x;\n"
            "    q\n"
            "}\n",
        )
        # #[cfg(any(test, unix))] compiles in production and must be checked.
        write(
            root,
            "crates/neha-space/src/ssh.rs",
            "#[cfg(any(test, unix))]\n"
            "pub fn bad() { let _ = crate::vault::x; }\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert "workers/mod.rs:3: Tier 2 `workers` must not depend upward on Tier 3 `commands`" in joined, joined
        assert "workers/mod.rs:5: Tier 2 `workers` must not import `board`" in joined, joined
        assert "ssh.rs:2: `ssh` must not import `vault`" in joined, joined


def test_forbidden_crate_dependencies_including_renamed_packages() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\n'
            'cp = { package = "neha-host", path = "../neha-host" }\n'
            'kube = "1"\n',
        )
        write(
            root,
            "crates/neha/Cargo.toml",
            '[package]\nname = "neha"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            '[dependencies]\nneha-space = { path = "../neha-space" }\n',
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert "forbidden dependency `neha-host`" in joined, joined
        assert "forbidden dependency `kube`" in joined, joined
        assert "crates/neha/Cargo.toml: forbidden dependency `neha-space`" in joined, joined


def test_host_is_pure_control_plane_and_space_cannot_depend_on_deployment() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-host/Cargo.toml",
            '[package]\nname = "neha-host"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\n'
            'neha-space = { path = "../neha-space" }\n'
            'neha-channel = { path = "../neha-channel" }\n'
            'neha-record-sql = { path = "../neha-record-sql" }\n'
            'neha-mcp = { path = "../neha-mcp" }\n',
        )
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'neha-deployment = { path = "../neha-deployment" }\n',
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        for bad in ("neha-space", "neha-channel", "neha-record-sql", "neha-mcp"):
            assert f"crates/neha-host/Cargo.toml: forbidden dependency `{bad}`" in joined, joined
        assert (
            "crates/neha-space/Cargo.toml: forbidden dependency `neha-deployment`" in joined
        ), joined


def test_space_cannot_depend_on_push_relay() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'neha-push-relay = { path = "../neha-push-relay" }\n',
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert (
            "crates/neha-space/Cargo.toml: forbidden dependency `neha-push-relay`"
            in joined
        ), joined


def test_space_cannot_depend_on_sql_directly() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'neha-sql = { path = "../neha-sql" }\n',
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert (
            "crates/neha-space/Cargo.toml: forbidden dependency `neha-sql`" in joined
        ), joined


def test_forbidden_crate_deps_are_transitive_in_metadata() -> None:
    arch = {
        "neha-record-sql": ("infra", False, False),
        "neha-telemetry": ("infra", False, True),
        "neha-loop": ("domain", False, False),
        "neha-ssh": ("infra", False, False),
        "neha-relay": ("app", False, False),
        "neha-space": ("app", False, False),
        "neha-host": ("app", False, False),
        "neha-app": ("app", False, False),
        "neha-deployment": ("app", False, False),
    }
    packages = [
        {"id": f"ws:{name}", "name": name} for name in sorted(arch)
    ] + [
        {"id": "ext:helper", "name": "helper"},
        {"id": "ext:mirror", "name": "mirror"},
        {"id": "ext:sqlx", "name": "sqlx"},
        {"id": "ext:russh", "name": "russh"},
        {"id": "ext:ssh-key", "name": "ssh-key"},
        {"id": "ext:argon2", "name": "argon2"},
        {"id": "ext:kube", "name": "kube"},
    ]

    def dep(pkg: str, kind: object = None) -> dict[str, object]:
        return {"pkg": pkg, "dep_kinds": [{"kind": kind}]}

    def node(name: str, deps: list[dict[str, object]]) -> dict[str, object]:
        return {"id": f"ws:{name}", "deps": deps}

    metadata = {
        "workspace_members": [f"ws:{name}" for name in sorted(arch)],
        "packages": packages,
        "resolve": {
            "nodes": [
                # The dev-only edge to neha-loop must not count, so the report
                # must use the normal path through neha-telemetry.
                node(
                    "neha-record-sql",
                    [dep("ws:neha-telemetry"), dep("ws:neha-loop", "dev")],
                ),
                node("neha-telemetry", [dep("ws:neha-loop")]),
                node("neha-loop", []),
                # Two normal paths reach the external sqlx; report one chain.
                node("neha-relay", [dep("ext:helper"), dep("ext:mirror")]),
                {"id": "ext:helper", "deps": [dep("ext:sqlx"), dep("ext:kube")]},
                {"id": "ext:mirror", "deps": [dep("ext:sqlx")]},
                {"id": "ext:sqlx", "deps": []},
                # App shells without `api = true` are sources too. The dev-only
                # edge to neha-deployment must not count. kube is reachable
                # through the infra adapter neha-ssh (encapsulated) and through
                # the non-infra neha-app -> helper route (still forbidden).
                # argon2 is reachable only through the infra adapter chain.
                node(
                    "neha-space",
                    [
                        dep("ws:neha-app"),
                        dep("ws:neha-ssh"),
                        dep("ws:neha-deployment", "dev"),
                    ],
                ),
                node("neha-ssh", [dep("ext:russh"), dep("ext:kube")]),
                {"id": "ext:russh", "deps": [dep("ext:ssh-key")]},
                {"id": "ext:ssh-key", "deps": [dep("ext:argon2")]},
                {"id": "ext:argon2", "deps": []},
                {"id": "ext:kube", "deps": []},
                node("neha-host", [dep("ws:neha-app")]),
                node("neha-app", [dep("ws:neha-relay"), dep("ext:helper")]),
                node("neha-deployment", []),
            ]
        },
    }
    problems = check_arch.check_metadata_graph(metadata, arch, frozenset())
    joined = "\n".join(problems)
    assert len(problems) == 5, problems
    assert (
        "crates/neha-record-sql/Cargo.toml: forbidden transitive dependency `neha-loop`"
        in joined
    ), joined
    assert "via neha-record-sql -> neha-telemetry -> neha-loop" in joined, joined
    assert "via neha-record-sql -> neha-loop" not in joined, joined
    assert joined.count("forbidden transitive dependency `sqlx`") == 1, joined
    assert "via neha-relay -> helper -> sqlx" in joined, joined
    assert "via neha-space -> neha-app -> neha-relay" in joined, joined
    assert "via neha-space -> neha-app -> helper -> kube" in joined, joined
    assert "via neha-host -> neha-app -> neha-relay" in joined, joined
    assert "transitive dependency `neha-deployment`" not in joined, joined
    assert "neha-space -> neha-deployment" not in joined, joined
    # The infra-adapter path to argon2 (and the shorter infra path to kube) is
    # encapsulated and must not be reported.
    assert "argon2" not in joined, joined
    assert "via neha-space -> neha-ssh" not in joined, joined


def test_infra_source_catches_transitive_external_forbidden_dep() -> None:
    arch = {
        "infra-src": ("infra", False, False),
        "infra-base": ("infra", False, True),
    }
    packages = [
        {"id": "ws:infra-src", "name": "infra-src"},
        {"id": "ws:infra-base", "name": "infra-base"},
        {"id": "ext:helper", "name": "helper"},
        {"id": "ext:russh", "name": "russh"},
        {"id": "ext:kube", "name": "kube"},
        {"id": "ext:argon2", "name": "argon2"},
    ]

    def dep(pkg: str, kind: object = None) -> dict[str, object]:
        return {"pkg": pkg, "dep_kinds": [{"kind": kind}]}

    metadata = {
        "workspace_members": ["ws:infra-src", "ws:infra-base"],
        "packages": packages,
        "resolve": {
            "nodes": [
                {
                    "id": "ws:infra-src",
                    "deps": [dep("ext:helper"), dep("ws:infra-base")],
                },
                {"id": "ws:infra-base", "deps": [dep("ext:russh")]},
                {"id": "ext:helper", "deps": [dep("ext:kube")]},
                {"id": "ext:russh", "deps": [dep("ext:argon2")]},
                {"id": "ext:kube", "deps": []},
                {"id": "ext:argon2", "deps": []},
            ]
        },
    }
    forbidden = {
        "infra-src": ({"kube", "argon2"}, "infra source must not reach forbidden external crates"),
    }
    problems = check_arch.check_metadata_graph(
        metadata,
        arch,
        frozenset(),
        forbidden_crate_deps=forbidden,
    )
    joined = "\n".join(problems)
    assert len(problems) == 1, problems
    assert (
        "crates/infra-src/Cargo.toml: forbidden transitive dependency `kube`" in joined
    ), joined
    assert "via infra-src -> helper -> kube" in joined, joined
    assert "argon2" not in joined, joined


def test_control_plane_isolation_including_super_and_group_imports() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-host/src/control_plane/mod.rs",
            "use super::runtime;\n",
        )
        write(
            root,
            "crates/neha-host/src/control_plane/routes.rs",
            "use crate::{auth, runtime};\npub fn bad(_: SpaceServer) {}\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert "control_plane/mod.rs:1: control_plane must not reference `crate::runtime`" in joined, joined
        assert "control_plane/routes.rs:1: control_plane must not reference `crate::runtime`" in joined, joined
        assert "control_plane/routes.rs:2: control_plane must not reference `SpaceServer`" in joined, joined


def test_control_plane_store_boundary_keeps_raw_store_test_only() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-host/src/control_plane/mod.rs",
            "pub fn store(&self) -> &HostStore { &self.store }\n"
            "#[cfg(test)]\nmod tests;\n",
        )
        write(
            root,
            "crates/neha-host/src/control_plane/routes.rs",
            "pub fn bad(cp: &ControlPlane) { let _ = cp.store(); }\n"
            "pub fn also_bad(cp: &ControlPlane) { let _ = cp.store.identities; }\n"
            "pub fn multi_line_bad(cp: &ControlPlane) {\n"
            "    let _ = cp\n"
            "        .store\n"
            "        .identities;\n"
            "}\n",
        )
        write(
            root,
            "crates/neha-host/src/control_plane/routes/mod.rs",
            "pub fn bad(cp: &ControlPlane) { let _ = cp.store(); }\n"
            "pub fn also_bad(cp: &ControlPlane) { let _ = cp.store.identities; }\n"
            "pub fn multi_line_bad(cp: &ControlPlane) {\n"
            "    let _ = cp\n"
            "        .store\n"
            "        .identities;\n"
            "}\n",
        )
        write(
            root,
            "crates/neha-host/src/control_plane/routes/auth.rs",
            "pub fn bad(cp: &ControlPlane) { let _ = cp.store(); }\n"
            "pub fn also_bad(cp: &ControlPlane) { let _ = cp.store.identities; }\n"
            "pub fn multi_line_bad(cp: &ControlPlane) {\n"
            "    let _ = cp\n"
            "        .store\n"
            "        .identities;\n"
            "}\n",
        )
        write(
            root,
            "crates/neha-host/src/control_plane/routes/tests.rs",
            "pub fn ok(cp: &ControlPlane) { let _ = cp.store(); let _ = cp.store.identities; }\n",
        )
        write(
            root,
            "crates/neha-deployment/src/runtime/mod.rs",
            "pub fn bad(cp: &ControlPlane) { let _ = cp.store(); }\n"
            "pub fn also_bad(cp: &ControlPlane) { let _ = cp.store.identities; }\n"
            "pub fn multi_line_bad(cp: &ControlPlane) {\n"
            "    let _ = cp\n"
            "        .store\n"
            "        .identities;\n"
            "}\n"
            "#[cfg(test)]\nmod tests {\n"
            "    fn fixture(cp: &ControlPlane) { let _ = cp.store(); }\n"
            "}\n",
        )
        write(
            root,
            "crates/neha-deployment/src/tests/probe.rs",
            "pub fn ok(cp: &ControlPlane) { let _ = cp.store(); let _ = cp.store.identities; }\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert (
            "control_plane/mod.rs:1: ControlPlane::store must stay "
            '#[cfg(any(test, feature = "test-support"))]' in joined
        ), joined
        for path in (
            "control_plane/routes.rs",
            "control_plane/routes/mod.rs",
            "control_plane/routes/auth.rs",
            "neha-deployment/src/runtime/mod.rs",
        ):
            for line in (1, 2, 5):
                assert (
                    f"{path}:{line}: production code must not reach the raw Host store"
                    in joined
                ), joined
        assert "neha-deployment/src/runtime/mod.rs:10" not in joined, joined
        assert "neha-deployment/src/tests/probe.rs" not in joined, joined
        assert "control_plane/routes/tests.rs" not in joined, joined

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-host/src/control_plane/mod.rs",
            '#[cfg(any(test, feature = "test-support"))]\n'
            "pub fn store(&self) -> &HostStore { &self.store }\n"
            "#[cfg(test)]\nmod tests;\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert "ControlPlane::store must stay" not in joined, joined
        assert "production code must not reach the raw Host store" not in joined, joined


def test_board_vault_upward_edges() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(root, "crates/neha-space/src/workers.rs", "use crate::board;\nuse crate::commands;\n")
        write(
            root,
            "crates/neha-space/src/ssh.rs",
            "#[cfg(not(test))]\nuse crate::vault;\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert "Tier 2 `workers` must not import `board`" in joined, joined
        assert "Tier 2 `workers` must not depend upward on Tier 3 `commands`" in joined, joined
        assert "`ssh` must not import `vault`" in joined, joined


def test_tier3_spine_forbidden_edges_and_allowed_downward_edges() -> None:
    assert check_arch.NEHA_SPACE_FORBIDDEN_T3_EDGES == frozenset(
        {
            ("commands", "server"),
            ("commands", "space"),
            ("server", "space"),
        }
    )

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        seed_command_modules(root)
        # The downward directions of the spine are allowed:
        # space -> server, space -> commands, and server -> commands.
        write(
            root,
            "crates/neha-space/src/space.rs",
            "use crate::server;\nuse crate::commands;\n",
        )
        write(root, "crates/neha-space/src/server.rs", "use crate::commands;\n")
        problems = run_checks(root)
        assert problems == [], problems

        # The reverse directions are forbidden, whether written with `crate::`
        # or `super::` chains reaching the crate root from nested submodules.
        write(root, "crates/neha-space/src/commands.rs", "use super::space;\n")
        write(
            root,
            "crates/neha-space/src/commands/board/sub.rs",
            "use super::other_cmd;\nuse super::super::super::server;\n",
        )
        write(
            root,
            "crates/neha-space/src/commands/board/nested/leaf.rs",
            "use super::super::super::super::space;\n",
        )
        write(root, "crates/neha-space/src/server.rs", "use super::space;\n")
        problems = run_checks(root)
        joined = "\n".join(problems)
        assert len(problems) == 4, problems
        assert "Tier 3 `commands` must not import `server`" in joined, joined
        assert "Tier 3 `commands` must not import `space`" in joined, joined
        assert "Tier 3 `server` must not import `space`" in joined, joined
        assert "other_cmd" not in joined, joined
        assert joined.count("forbidden Tier-3 spine edge") == 4, joined


def test_ratchet_allows_known_edge_and_rejects_stale_entry() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(root, "crates/neha-space/src/billing.rs", "use crate::commands;\n")
        allow = frozenset({
            ("crates/neha-space/src/billing.rs", "commands"),
            ("crates/neha-space/src/store.rs", "workers"),
        })
        problems = run_checks(root, allow, frozenset())
        assert len(problems) == 1, problems
        assert "stale NEHA_SPACE_UPWARD_ALLOWLIST entry" in problems[0], problems[0]
        assert "crates/neha-space/src/store.rs" in problems[0], problems[0]


def test_default_layer_allowlists_are_empty_and_reject_new_edges() -> None:
    assert check_arch.NEHA_SPACE_UPWARD_ALLOWLIST == frozenset()
    assert check_arch.WORKSPACE_LAYER_ALLOWLIST == frozenset()

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        # A new upward edge in neha-space must fail under the production
        # (default) allowlist without passing an explicit empty set.
        write(root, "crates/neha-space/src/workers.rs", "use crate::commands;\n")
        problems = run_checks(root)
        assert any(
            "Tier 2 `workers` must not depend upward on Tier 3 `commands`" in problem
            for problem in problems
        ), problems

        # A new workspace layer edge must also fail under the default allowlist.
        write(root, "crates/neha-space/src/workers.rs", "use crate::billing;\n")
        write(
            root,
            "crates/neha-host/Cargo.toml",
            '[package]\nname = "neha-host"\n'
            '[package.metadata.arch]\nlayer = "app"\n',
        )
        write(
            root,
            "crates/neha-loop/Cargo.toml",
            '[package]\nname = "neha-loop"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            '[dependencies]\nneha-host = { path = "../neha-host" }\n',
        )
        problems = run_checks(root)
        assert any(
            "`domain` crate `neha-loop` must not depend on `app` crate `neha-host`" in problem
            for problem in problems
        ), problems


def test_api_crate_name_and_app_api_metadata_are_equivalent() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-good-api/Cargo.toml",
            '[package]\nname = "neha-good-api"\n'
            '[package.metadata.arch]\nlayer = "app"\napi = true\n',
        )
        for crate, layer in (
            ("neha-domain-api", "domain"),
            ("neha-infra-api", "infra"),
        ):
            write(
                root,
                f"crates/{crate}/Cargo.toml",
                f'[package]\nname = "{crate}"\n'
                f'[package.metadata.arch]\nlayer = "{layer}"\n',
            )
        write(
            root,
            "crates/neha-partial-api/Cargo.toml",
            '[package]\nname = "neha-partial-api"\n'
            '[package.metadata.arch]\nlayer = "app"\napi = false\n',
        )
        write(
            root,
            "crates/neha-widget/Cargo.toml",
            '[package]\nname = "neha-widget"\n'
            '[package.metadata.arch]\nlayer = "app"\napi = true\n',
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert len(problems) == 4, problems
        assert "crates/neha-good-api/Cargo.toml" not in joined, joined
        for crate in ("neha-domain-api", "neha-infra-api", "neha-partial-api"):
            assert (
                f"crates/{crate}/Cargo.toml: crate `{crate}` ends with `-api`, so "
                f"`[package.metadata.arch]` must declare `layer = \"app\"` and `api = true`"
                in problems
            ), problems
        assert (
            "crates/neha-widget/Cargo.toml: `[package.metadata.arch]` declares "
            "`layer = \"app\"` and `api = true`, so crate `neha-widget` must have "
            "an `-api` name suffix"
            in joined
        ), joined


def test_neha_forbids_any_sibling_workspace_crate_dependency() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        for crate in ("neha-record", "neha-extra", "neha-workspace-member"):
            write(
                root,
                f"crates/{crate}/Cargo.toml",
                f'[package]\nname = "{crate}"\n'
                '[package.metadata.arch]\nlayer = "domain"\n',
            )
        write(
            root,
            "Cargo.toml",
            "[workspace]\nmembers = [\n"
            '  "crates/neha",\n'
            '  "crates/neha-space",\n'
            '  "crates/neha-record",\n'
            '  "crates/neha-extra",\n'
            '  "crates/neha-workspace-member",\n'
            "]\n"
            "[workspace.dependencies]\n"
            'ws_alias = { package = "neha-workspace-member", '
            'path = "crates/neha-workspace-member" }\n',
        )
        write(
            root,
            "crates/neha/Cargo.toml",
            '[package]\nname = "neha"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            "[dependencies]\n"
            'serde = "1"\n'
            'neha-record = { path = "../neha-record" }\n'
            'renamed_alias = { package = "neha-extra", path = "../neha-extra" }\n'
            "ws_alias.workspace = true\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        assert len(problems) == 3, problems
        guidance = (
            "keep `neha` pure domain/record/wire types with zero sibling crate dependencies"
        )
        for crate in ("neha-record", "neha-extra", "neha-workspace-member"):
            assert (
                f"crates/neha/Cargo.toml: forbidden dependency `{crate}` ({guidance})"
                in problems
            ), problems


def test_workspace_layer_metadata_naming_and_matrix() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        # Valid named infra base + adapter + api contract.
        write(
            root,
            "crates/neha-net/Cargo.toml",
            '[package]\nname = "neha-net"\n'
            '[package.metadata.arch]\nlayer = "infra"\nbase = true\n'
            '[dependencies]\nneha = { path = "../neha" }\n',
        )
        write(
            root,
            "crates/neha-ssh/Cargo.toml",
            '[package]\nname = "neha-ssh"\n'
            '[package.metadata.arch]\nlayer = "infra"\n'
            '[dependencies]\nneha = { path = "../neha" }\nneha-net = { path = "../neha-net" }\n',
        )
        write(
            root,
            "crates/neha-host-api/Cargo.toml",
            '[package]\nname = "neha-host-api"\n'
            '[package.metadata.arch]\nlayer = "app"\napi = true\n'
            '[dependencies]\nneha = { path = "../neha" }\n',
        )
        assert run_checks(root, frozenset(), frozenset()) == []

        # Root workspace dependency rename + unlisted member + extra member outside crates/.
        write(
            root,
            "Cargo.toml",
            '[workspace]\nmembers = [\n'
            '  "crates/neha",\n'
            '  "crates/neha-space",\n'
            '  "crates/neha-net",\n'
            '  "crates/neha-ssh",\n'
            '  "crates/neha-host-api",\n'
            '  "crates/neha-common",\n'
            '  "crates/neha-space-bot",\n'
            '  "crates/neha-model",\n'
            '  "crates/neha-unlabeled",\n'
            '  "crates/neha-badmeta",\n'
            '  "tools/extra-helper",\n'
            ']\n'
            '[workspace.dependencies]\n'
            'http_client = { package = "reqwest", version = "0.13" }\n'
            'ssh_adapter = { package = "neha-ssh", path = "crates/neha-ssh" }\n',
        )
        write(
            root,
            "crates/neha-orphan/Cargo.toml",
            '[package]\nname = "neha-orphan"\n'
            '[package.metadata.arch]\nlayer = "domain"\n',
        )
        write(
            root,
            "tools/extra-helper/Cargo.toml",
            '[package]\nname = "neha-extra-helper"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            '[build-dependencies]\nhttp_client.workspace = true\n'
            '[target.\'cfg(unix)\'.dependencies]\nssh_adapter.workspace = true\n',
        )
        write(
            root,
            "crates/neha-common/Cargo.toml",
            '[package]\nname = "neha-common"\n'
            '[package.metadata.arch]\nlayer = "infra"\nbase = true\n'
            '[dependencies]\nneha-ssh = { path = "../neha-ssh" }\n',
        )
        write(
            root,
            "crates/neha-space-bot/Cargo.toml",
            '[package]\nname = "neha-space-bot"\n'
            '[package.metadata.arch]\nlayer = "domain"\napi = true\n'
            '[dependencies]\nneha-ssh = { path = "../neha-ssh" }\nneha-host-api = { path = "../neha-host-api" }\n'
            '[build-dependencies]\nsqlx = "0.9"\n',
        )
        write(
            root,
            "crates/neha-model/Cargo.toml",
            '[package]\nname = "neha-model"\n'
            '[package.metadata.arch]\nlayer = "infra"\n'
            '[dependencies]\nneha-ssh = { path = "../neha-ssh" }\nneha-host-api = { path = "../neha-host-api" }\n',
        )
        write(
            root,
            "crates/neha-unlabeled/Cargo.toml",
            '[package]\nname = "neha-unlabeled"\n',
        )
        write(
            root,
            "crates/neha-badmeta/Cargo.toml",
            '[package]\nname = "neha-badmeta"\n'
            '[package.metadata.arch]\nlayer = "domain"\nbase = true\nextra = 1\napi = "yes"\n',
        )
        write(
            root,
            "crates/neha-host-api/Cargo.toml",
            '[package]\nname = "neha-host-api"\n'
            '[package.metadata.arch]\nlayer = "app"\napi = true\n'
            '[dependencies]\nneha-net = { path = "../neha-net" }\nreqwest = "0.13"\n',
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert "crates/neha-orphan/Cargo.toml: crate under `crates/` is missing from root `[workspace].members`" in joined, joined
        assert "forbidden catch-all crate name `neha-common`" in joined, joined
        assert "forbidden catch-all crate name `neha-extra-helper`" in joined, joined
        assert "tools/extra-helper/Cargo.toml: `domain` crate `neha-extra-helper` must not depend on heavy I/O crate `reqwest`" in joined, joined
        assert "tools/extra-helper/Cargo.toml: `domain` crate `neha-extra-helper` must not depend on `infra` crate `neha-ssh`" in joined, joined
        assert "must not use the `neha-space-` prefix" in joined, joined
        assert "missing `[package.metadata.arch]`" in joined, joined
        assert "unknown `[package.metadata.arch]` key(s): extra" in joined, joined
        assert "`[package.metadata.arch].api` must be a boolean" in joined, joined
        assert "base = true` is only valid on `layer = \"infra\"`" in joined, joined
        assert "api = true` is only valid on `layer = \"app\"`" in joined, joined
        assert "`domain` crate `neha-space-bot` must not depend on `infra` crate `neha-ssh`" in joined, joined
        assert "`domain` crate `neha-space-bot` must not depend on `app` crate `neha-host-api`" in joined, joined
        assert "`domain` crate `neha-space-bot` must not depend on heavy I/O crate `sqlx`" in joined, joined
        assert "`infra(base)` crate `neha-common` must not depend on `infra` adapter `neha-ssh`" in joined, joined
        assert "`infra` adapter `neha-model` must not depend on sibling `infra` adapter `neha-ssh`" in joined, joined
        assert "`infra` crate `neha-model` must not depend on `app` crate `neha-host-api`" in joined, joined
        assert "`app(api)` wire contract `neha-host-api` must depend only on `domain` crates" in joined, joined
        assert "`app(api)` crate `neha-host-api` must not depend on heavy I/O crate `reqwest`" in joined, joined


def test_workspace_layer_ratchet_and_transitive_metadata_graph() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-loop/Cargo.toml",
            '[package]\nname = "neha-loop"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            '[dependencies]\nneha-computer = { path = "../neha-computer" }\n',
        )
        write(
            root,
            "crates/neha-computer/Cargo.toml",
            '[package]\nname = "neha-computer"\n'
            '[package.metadata.arch]\nlayer = "infra"\n',
        )
        allow = frozenset({
            ("neha-loop", "neha-computer"),
            ("neha-loop", "neha-space"),
        })
        problems = run_checks(root, frozenset(), allow)
        assert len(problems) == 1, problems
        assert "stale WORKSPACE_LAYER_ALLOWLIST entry" in problems[0], problems[0]

    # Transitive checks:
    # 1. `neha-loop -> neha-computer` is allowlisted ONLY as `neha-loop`'s direct edge.
    # 2. A second, non-allowlisted path `neha-loop -> neha-sub -> neha-computer` MUST fail.
    # 3. `neha-space-api -> neha-loop -> neha-computer -> reqwest` MUST fail (both layer and heavy I/O).
    # 4. `neha-channel -> neha-loop -> neha-computer` MUST fail (transitive sibling infra).
    # 5. Build deps, multi-entry dev+normal deps, and empty `dep_kinds` (fail-closed) MUST all be checked;
    #    pure dev deps MUST be skipped.
    arch = {
        "neha-loop": ("domain", False, False),
        "neha-sub": ("domain", False, False),
        "neha-computer": ("infra", False, False),
        "neha-channel": ("infra", False, False),
        "neha-space-api": ("app", True, False),
        "neha-host-api": ("app", True, False),
    }
    metadata = {
        "workspace_members": [
            "ws:neha-loop",
            "ws:neha-sub",
            "ws:neha-computer",
            "ws:neha-channel",
            "ws:neha-space-api",
            "ws:neha-host-api",
        ],
        "packages": [
            {"id": "ws:neha-loop", "name": "neha-loop"},
            {"id": "ws:neha-sub", "name": "neha-sub"},
            {"id": "ws:neha-computer", "name": "neha-computer"},
            {"id": "ws:neha-channel", "name": "neha-channel"},
            {"id": "ws:neha-space-api", "name": "neha-space-api"},
            {"id": "ws:neha-host-api", "name": "neha-host-api"},
            {"id": "ext:helper", "name": "helper"},
            {"id": "ext:reqwest", "name": "reqwest"},
            {"id": "ext:sqlx", "name": "sqlx"},
            {"id": "ext:hyper", "name": "hyper"},
            {"id": "ext:rustls", "name": "rustls"},
        ],
        "resolve": {
            "nodes": [
                {
                    "id": "ws:neha-loop",
                    "deps": [
                        {"pkg": "ws:neha-computer", "dep_kinds": [{"kind": None}]},
                        {"pkg": "ws:neha-sub", "dep_kinds": [{"kind": None}]},
                        {"pkg": "ext:sqlx", "dep_kinds": [{"kind": "dev"}]},
                    ],
                },
                {
                    "id": "ws:neha-sub",
                    "deps": [
                        {"pkg": "ws:neha-computer", "dep_kinds": [{"kind": "dev"}, {"kind": None}]},
                    ],
                },
                {
                    "id": "ws:neha-computer",
                    "deps": [{"pkg": "ext:reqwest", "dep_kinds": [{"kind": None}]}],
                },
                {
                    "id": "ws:neha-channel",
                    "deps": [{"pkg": "ws:neha-loop", "dep_kinds": [{"kind": None}]}],
                },
                {
                    "id": "ws:neha-space-api",
                    "deps": [
                        {"pkg": "ws:neha-loop", "dep_kinds": [{"kind": None}]},
                        {"pkg": "ext:hyper", "dep_kinds": []},
                    ],
                },
                {
                    "id": "ws:neha-host-api",
                    "deps": [{"pkg": "ext:helper", "dep_kinds": [{"kind": "build"}]}],
                },
                {
                    "id": "ext:helper",
                    "deps": [{"pkg": "ext:rustls", "dep_kinds": [{"kind": None}]}],
                },
            ]
        },
    }
    meta_problems = check_arch.check_metadata_graph(
        metadata,
        arch,
        frozenset({("neha-loop", "neha-computer")}),
    )
    joined = "\n".join(meta_problems)
    assert "neha-loop -> neha-sub -> neha-computer" in joined, joined
    assert "neha-loop -> neha-sub -> neha-computer -> reqwest" in joined, joined
    assert "neha-channel -> neha-loop -> neha-computer" in joined, joined
    assert "neha-space-api -> neha-loop -> neha-computer" in joined, joined
    assert "neha-space-api -> neha-loop -> neha-computer -> reqwest" in joined, joined
    assert "neha-space-api -> hyper" in joined, joined
    assert "neha-host-api -> helper -> rustls" in joined, joined
    # Pure dev dep `neha-loop -> sqlx` must not trigger.
    assert "neha-loop -> sqlx" not in joined, joined


def test_record_domain_and_sql_adapter_dependency_boundaries() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-loop/Cargo.toml",
            '[package]\nname = "neha-loop"\n'
            '[package.metadata.arch]\nlayer = "domain"\n',
        )
        write(
            root,
            "crates/neha-record/Cargo.toml",
            '[package]\nname = "neha-record"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            '[dependencies]\n'
            'sqlx = "1"\n'
            'neha-loop = { path = "../neha-loop" }\n'
            'neha-space = { path = "../neha-space" }\n',
        )
        write(
            root,
            "crates/neha-record-sql/Cargo.toml",
            '[package]\nname = "neha-record-sql"\n'
            '[package.metadata.arch]\nlayer = "infra"\n'
            '[dependencies]\n'
            'neha-loop = { path = "../neha-loop" }\n'
            'neha-bot = { path = "../neha-bot" }\n'
            'neha-space = { path = "../neha-space" }\n',
        )
        write(
            root,
            "crates/neha-space-api/Cargo.toml",
            '[package]\nname = "neha-space-api"\n'
            '[package.metadata.arch]\nlayer = "app"\napi = true\n'
            '[dependencies]\n'
            'neha-record = { path = "../neha-record" }\n',
        )
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'neha-record = { path = "../neha-record" }\n'
            'neha-record-sql = { path = "../neha-record-sql" }\n',
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert (
            "`domain` crate `neha-record` must not depend on heavy I/O crate `sqlx`"
            in joined
        ), joined
        assert (
            "crates/neha-record/Cargo.toml: `domain` crate `neha-record` must not depend on "
            "`app` crate `neha-space`" in joined
        ), joined
        assert (
            "crates/neha-record/Cargo.toml: `domain` crate `neha-record` must not depend on "
            "peer `domain` crate `neha-loop`" in joined
        ), joined
        assert (
            "crates/neha-record-sql/Cargo.toml: `infra` crate `neha-record-sql` must not "
            "depend on `app` crate `neha-space`"
            in joined
        ), joined
        assert (
            "crates/neha-record-sql/Cargo.toml: forbidden dependency `neha-loop`"
            in joined
        ), joined
        assert (
            "crates/neha-record-sql/Cargo.toml: forbidden dependency `neha-bot`"
            in joined
        ), joined
        assert (
            "`infra` crate `neha-record-sql` must not depend on `app` crate `neha-space`"
            in joined
        ), joined
        assert "crates/neha-space-api/Cargo.toml: forbidden" not in joined, joined
        assert "crates/neha-space/Cargo.toml: forbidden" not in joined, joined
        assert (
            "`app(api)` wire contract `neha-space-api` must depend only on `domain`"
            not in joined
        ), joined


def test_vault_domain_and_space_external_import_boundaries() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        for crate, layer in (
            ("neha-ssh", "infra"),
            ("neha-computer", "infra"),
            ("neha-record", "domain"),
            ("neha-record-sql", "infra"),
        ):
            write(
                root,
                f"crates/{crate}/Cargo.toml",
                f'[package]\nname = "{crate}"\n'
                f'[package.metadata.arch]\nlayer = "{layer}"\n'
                "[dependencies]\n"
                'neha-vault = { path = "../neha-vault" }\n',
            )
        write(
            root,
            "crates/neha-vault/Cargo.toml",
            '[package]\nname = "neha-vault"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            "[dependencies]\n"
            'neha = { path = "../neha" }\n'
            'neha-record = { path = "../neha-record" }\n'
            'neha-space = { path = "../neha-space" }\n'
            'neha-record-sql = { path = "../neha-record-sql" }\n'
            'neha-ssh = { path = "../neha-ssh" }\n'
            'neha-computer = { path = "../neha-computer" }\n',
        )
        # Every forbidden adapter and the Record domain stay below the Vault;
        # only Tier 3 app modules outside `board` may call the external Vault crate.
        write(
            root,
            "crates/neha-space/src/store.rs",
            "use neha_vault::VaultSelection;\n",
        )
        write(
            root,
            "crates/neha-space/src/workers.rs",
            "use neha_vault::VaultSelection;\n",
        )
        write(
            root,
            "crates/neha-space/src/channel.rs",
            "use neha_vault::VaultSelection;\n",
        )
        write(
            root,
            "crates/neha-space/src/board.rs",
            "use neha_bot::run;\nuse neha_vault::VaultSelection;\n",
        )
        write(
            root,
            "crates/neha-space/src/billing.rs",
            "use {\n"
            "    ::neha_vault as vault,\n"
            "    std::collections::HashMap,\n"
            "};\n"
            "use vault::VaultSelection;\n",
        )
        write(
            root,
            "crates/neha-space/src/ssh.rs",
            "extern crate neha_vault as vault;\n",
        )
        write(
            root,
            "crates/neha-space/src/commands.rs",
            "use crate::board;\n"
            "use {\n"
            "    ::neha_vault as vault,\n"
            "    std::collections::HashMap,\n"
            "};\n"
            "use vault::VaultSelection;\n"
            "use neha_vault::VaultSelection;\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        for crate in ("neha-ssh", "neha-computer", "neha-record-sql"):
            assert (
                f"crates/{crate}/Cargo.toml: forbidden dependency `neha-vault`" in joined
            ), joined
        assert (
            "crates/neha-record/Cargo.toml: `domain` crate `neha-record` must not depend on "
            "peer `domain` crate `neha-vault`" in joined
        ), joined
        for crate, layer in (
            ("neha-space", "app"),
            ("neha-record-sql", "infra"),
            ("neha-ssh", "infra"),
            ("neha-computer", "infra"),
        ):
            assert (
                f"crates/neha-vault/Cargo.toml: `domain` crate `neha-vault` must not depend "
                f"on `{layer}` crate `{crate}`" in joined
            ), joined
        assert (
            "crates/neha-vault/Cargo.toml: forbidden dependency `neha`" not in joined
        ), joined
        assert (
            "crates/neha-vault/Cargo.toml: forbidden dependency `neha-record`" not in joined
        ), joined
        assert (
            "crates/neha-space/src/store.rs:1: `store` must not import `neha_vault`"
            in joined
        ), joined
        assert (
            "crates/neha-space/src/workers.rs:1: `workers` must not import `neha_vault`"
            in joined
        ), joined
        assert (
            "crates/neha-space/src/channel.rs:1: `channel` must not import `neha_vault`"
            in joined
        ), joined
        assert (
            "crates/neha-space/src/board.rs:2: `board` must not import `neha_vault`"
            in joined
        ), joined
        assert (
            "crates/neha-space/src/billing.rs:2: `billing` must not import `neha_vault`"
            in joined
        ), joined
        assert (
            "crates/neha-space/src/ssh.rs:1: `ssh` must not import `neha_vault`"
            in joined
        ), joined
        assert (
            "crates/neha-space/src/commands.rs:2: `commands` must not import `neha_vault`"
            not in joined
        ), joined
        assert "crates/neha-space/src/commands.rs" not in joined, joined


def test_space_external_bot_and_vault_alias_scanning() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "Cargo.toml",
            "[workspace.dependencies]\n"
            'bot_ws = { package = "neha-bot", path = "crates/neha-bot" }\n',
        )
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            "[dependencies]\n"
            'neha = { path = "../neha" }\n'
            'bot-alias = { package = "neha-bot", path = "../neha-bot" }\n'
            'vault-alias = { package = "neha-vault", path = "../neha-vault" }\n'
            "bot_ws.workspace = true\n"
            "[dev-dependencies]\n"
            'bot-dev-alias = { package = "neha-bot", path = "../neha-bot" }\n',
        )
        write(
            root,
            "crates/neha-space/src/store.rs",
            "use bot_alias::run::RunQueue;\n"
            "use vault_alias::VaultSelection;\n"
            "use bot_ws::task;\n"
            "use neha_bot::process;\n"
            "use neha_vault::VaultSelection;\n"
            "#[cfg(test)]\n"
            "mod inline_tests {\n"
            "    use bot_dev_alias::test_helper;\n"
            "    use neha_bot::test_only;\n"
            "    use vault_alias::test_vault;\n"
            "}\n",
        )
        write(
            root,
            "crates/neha-space/src/workers.rs",
            "use neha_bot::run::RunQueue;\n"
            "use crate::billing;\n",
        )
        write(
            root,
            "crates/neha-space/src/ssh.rs",
            "use vault_alias::VaultSelection;\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    use bot_dev_alias::test_helper;\n"
            "    use neha_bot::test_only;\n"
            "}\n",
        )
        write(
            root,
            "crates/neha-space/src/vault.rs",
            "use crate::store;\n"
            "use neha_vault::VaultSelection;\n"
            "use vault_alias::VaultSelection as AliasedVault;\n"
            "use neha_bot::runtime::X;\n"
            "use bot_alias::y;\n",
        )
        write(
            root,
            "crates/neha-space/src/board.rs",
            "use crate::store;\n"
            "use neha_bot::x;\n"
            "use bot_alias::y;\n",
        )
        write(
            root,
            "crates/neha-space/src/commands.rs",
            "use crate::board;\n"
            "use crate::vault;\n"
            "use neha_bot::x;\n"
            "use bot_alias::y;\n"
            "use vault_alias::VaultSelection;\n"
            "use neha_vault::z;\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        assert len(problems) == 9, problems
        joined = "\n".join(problems)
        for expected in (
            "crates/neha-space/src/store.rs:1: `store` must not import `neha_bot`",
            "crates/neha-space/src/store.rs:2: `store` must not import `neha_vault`",
            "crates/neha-space/src/store.rs:3: `store` must not import `neha_bot`",
            "crates/neha-space/src/store.rs:4: `store` must not import `neha_bot`",
            "crates/neha-space/src/store.rs:5: `store` must not import `neha_vault`",
            "crates/neha-space/src/workers.rs:1: `workers` must not import `neha_bot`",
            "crates/neha-space/src/ssh.rs:1: `ssh` must not import `neha_vault`",
            "crates/neha-space/src/vault.rs:4: `vault` must not import `neha_bot`",
            "crates/neha-space/src/vault.rs:5: `vault` must not import `neha_bot`",
        ):
            assert expected in joined, joined
        for allowed in (
            "crates/neha-space/src/board.rs",
            "crates/neha-space/src/commands.rs",
            "vault.rs:2",
            "vault.rs:3",
            "store.rs:8",
            "store.rs:9",
            "store.rs:10",
            "ssh.rs:4",
            "ssh.rs:5",
        ):
            assert allowed not in joined, joined

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        # An alias that takes the other package's canonical crate name resolves
        # to the aliased package only; it must not report both crates.
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            "[dependencies]\n"
            'neha = { path = "../neha" }\n'
            'neha_vault = { package = "neha-bot", path = "../neha-bot" }\n'
            'bot_kit = { package = "neha-vault", path = "../neha-vault" }\n',
        )
        write(
            root,
            "crates/neha-space/src/store.rs",
            "use neha_vault::VaultSelection;\n"
            "use bot_kit::VaultSelection;\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        assert len(problems) == 2, problems
        joined = "\n".join(problems)
        assert (
            "crates/neha-space/src/store.rs:1: `store` must not import `neha_bot`"
            in joined
        ), joined
        assert (
            "crates/neha-space/src/store.rs:2: `store` must not import `neha_vault`"
            in joined
        ), joined
        assert "store.rs:1: `store` must not import `neha_vault`" not in joined, joined
        assert "store.rs:2: `store` must not import `neha_bot`" not in joined, joined


def test_cli_entry_passes_on_synthetic_repo() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write_allowlisted_domain_tokens(root)
        result = subprocess.run(
            [sys.executable, str(CHECKER), "--root", str(root)],
            capture_output=True,
            text=True,
            check=False,
        )
        assert result.returncode == 0, result.stdout + result.stderr
        assert "architecture checks passed" in result.stdout


def test_information_schema_guard_rejects_production_sql() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/src/store.rs",
            "// information_schema.tables in a comment is allowed\n"
            'pub const SQL: &str = "SELECT data_type FROM Information_Schema.columns";\n'
            "#[cfg(test)]\n"
            "mod tests {\n"
            '    const SQL: &str = "SELECT * FROM information_schema.tables";\n'
            "}\n"
            "#[cfg(test)]\n"
            'fn test_only() -> &\'static str { "SELECT * FROM information_schema.columns" }\n',
        )
        write(
            root,
            "crates/neha-host/src/routes.rs",
            "pub fn probe() -> &'static str { \"select * from information_schema.tables\" }\n",
        )
        write(
            root,
            "crates/neha-deployment/src/postgres/probe.rs",
            'pub const SQL: &str = "SELECT * FROM information_schema.columns";\n',
        )
        write(
            root,
            "crates/neha-gateway/src/postgres.rs",
            'pub const SQL: &str = "SELECT * FROM information_schema.tables";\n',
        )
        problems = run_checks(root, frozenset(), frozenset())
        assert len(problems) == 4, problems
        assert (
            "crates/neha-deployment/src/postgres/probe.rs:1: production code must not query "
            "`information_schema.`"
            in problems[0]
        ), problems
        assert (
            "crates/neha-gateway/src/postgres.rs:1: production code must not query "
            "`information_schema.`"
            in problems[1]
        ), problems
        assert (
            "crates/neha-space/src/store.rs:2: production code must not query `information_schema.`"
            in problems[2]
        ), problems
        assert (
            "crates/neha-host/src/routes.rs:1: production code must not query `information_schema.`"
            in problems[3]
        ), problems
        assert "pg_catalog" in problems[0] and "existing_tables" in problems[0], problems


def test_information_schema_guard_ignores_comments_and_test_only_files() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        seed_command_modules(root)
        write(
            root,
            "crates/neha-space/src/ssh.rs",
            "// information_schema.tables\n"
            "/* information_schema.columns */\n"
            "pub fn ok() {}\n",
        )
        write(
            root,
            "crates/neha-space/src/commands.rs",
            "use crate::vault;\n#[cfg(test)]\nmod tests;\n",
        )
        write(
            root,
            "crates/neha-space/src/commands/tests.rs",
            'pub const SQL: &str = "SELECT * FROM information_schema.columns";\n',
        )
        write(
            root,
            "crates/neha-space/src/tests/probe.rs",
            'pub const SQL: &str = "SELECT * FROM information_schema.tables";\n',
        )
        write(
            root,
            "crates/neha-space/src/workers.rs",
            "// information_schema.columns only in a comment\npub fn ok() {}\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        assert problems == [], problems


def test_information_schema_allowlist_ratchet() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/src/store.rs",
            'pub const SQL: &str = "SELECT * FROM information_schema.tables";\n',
        )
        allowed = frozenset({"crates/neha-space/src/store.rs"})
        assert check_arch.check_no_information_schema(root, allowed) == []
        problems = check_arch.check_no_information_schema(
            root,
            frozenset({
                "crates/neha-space/src/store.rs",
                "crates/neha-space/src/ssh.rs",
            }),
        )
        assert len(problems) == 1, problems
        assert "stale INFORMATION_SCHEMA_ALLOWLIST entry" in problems[0], problems
        assert "crates/neha-space/src/ssh.rs" in problems[0], problems


def test_bot_domain_dependency_boundaries() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        for crate, layer in (
            ("neha-record", "domain"),
            ("neha-vault", "domain"),
            ("neha-computer", "infra"),
            ("neha-app", "app"),
        ):
            write(
                root,
                f"crates/{crate}/Cargo.toml",
                f'[package]\nname = "{crate}"\n'
                f'[package.metadata.arch]\nlayer = "{layer}"\n',
            )
        write(
            root,
            "crates/neha-loop/Cargo.toml",
            '[package]\nname = "neha-loop"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            "[dependencies]\n"
            'neha-bot = { path = "../neha-bot" }\n',
        )
        write(
            root,
            "crates/neha-bot/Cargo.toml",
            '[package]\nname = "neha-bot"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            "[dependencies]\n"
            'neha = { path = "../neha" }\n'
            'neha-loop = { path = "../neha-loop" }\n'
            'neha-record = { path = "../neha-record" }\n'
            'neha-vault = { path = "../neha-vault" }\n'
            'neha-space = { path = "../neha-space" }\n'
            'neha-computer = { path = "../neha-computer" }\n'
            'neha-app = { path = "../neha-app" }\n'
            'sqlx = "1"\n',
        )
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            "[dependencies]\n"
            'neha = { path = "../neha" }\n'
            'neha-bot = { path = "../neha-bot" }\n',
        )
        write(root, "crates/neha-bot/src/lib.rs", "pub fn ok() {}\n")
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert (
            "crates/neha-loop/Cargo.toml: `domain` crate `neha-loop` must not depend on "
            "peer `domain` crate `neha-bot`" in joined
        ), joined
        for crate, layer in (
            ("neha-space", "app"),
            ("neha-computer", "infra"),
            ("neha-app", "app"),
        ):
            assert (
                f"`domain` crate `neha-bot` must not depend on `{layer}` crate `{crate}`"
                in joined
            ), joined
        assert (
            "`domain` crate `neha-bot` must not depend on heavy I/O crate `sqlx`"
            in joined
        ), joined
        assert (
            "crates/neha-bot/Cargo.toml: `domain` crate `neha-bot` must not depend on peer"
            not in joined
        ), joined
        for crate in ("neha", "neha-loop", "neha-record", "neha-vault"):
            assert (
                f"crates/neha-bot/Cargo.toml: forbidden dependency `{crate}`"
                not in joined
            ), joined
        assert (
            "crates/neha-space/Cargo.toml: forbidden dependency `neha-bot`"
            not in joined
        ), joined


def test_relay_dependency_boundaries() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-relay/Cargo.toml",
            '[package]\nname = "neha-relay"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            "[dependencies]\n"
            'neha-space = { path = "../neha-space" }\n'
            'neha-host = { path = "../neha-host" }\n'
            'neha-host-api = { path = "../neha-host-api" }\n'
            'neha-gateway = { path = "../neha-gateway" }\n'
            'neha-deployment = { path = "../neha-deployment" }\n'
            'neha-space-api = { path = "../neha-space-api" }\n'
            'neha-sql = { path = "../neha-sql" }\n'
            'neha-record-sql = { path = "../neha-record-sql" }\n'
            'sqlx = "0.9"\n',
        )
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            "[dependencies]\n"
            'neha = { path = "../neha" }\n'
            'neha-relay = { path = "../neha-relay" }\n',
        )
        write(
            root,
            "crates/neha-host/Cargo.toml",
            '[package]\nname = "neha-host"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\nneha-relay = { path = "../neha-relay" }\n',
        )
        write(
            root,
            "crates/neha-app/Cargo.toml",
            '[package]\nname = "neha-app"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\nneha-relay = { path = "../neha-relay" }\n',
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        for bad in (
            "neha-space",
            "neha-host",
            "neha-host-api",
            "neha-gateway",
            "neha-deployment",
            "neha-space-api",
            "neha-sql",
            "neha-record-sql",
            "sqlx",
        ):
            assert (
                f"crates/neha-relay/Cargo.toml: forbidden dependency `{bad}`" in joined
            ), joined
        assert (
            "crates/neha-space/Cargo.toml: forbidden dependency `neha-relay`" in joined
        ), joined
        assert (
            "crates/neha-host/Cargo.toml: forbidden dependency `neha-relay`" in joined
        ), joined
        assert "crates/neha-app/Cargo.toml" not in joined, joined

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-relay/Cargo.toml",
            '[package]\nname = "neha-relay"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\nserde = "1"\n',
        )
        write(
            root,
            "crates/neha-app/Cargo.toml",
            '[package]\nname = "neha-app"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            '[dependencies]\nneha-relay = { path = "../neha-relay" }\n',
        )
        assert run_checks(root, frozenset(), frozenset()) == []


def test_invalid_space_tier_headers_are_rejected_without_inheriting() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/src/lib.rs",
            "// Tier 0 (invalid)\n"
            "mod stray;\n\n"
            "// Tier 1 (base)\n"
            "mod store {\n"
            "    // Tier 99 inside a nested block must be ignored\n"
            "    pub fn ok() {}\n"
            "}\n\n"
            "// Tier 2 (subsystems)\n"
            "mod billing;\n"
            "mod channel;\n"
            "mod ssh;\n"
            "mod workers;\n\n"
            "// Tier 3 (app)\n"
            "mod commands;\n"
            "mod vault;\n\n"
            "// Tier 4 (removed)\n"
            "mod board;\n",
        )
        write(root, "crates/neha-space/src/stray.rs", "pub fn ok() {}\n")
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert len(problems) == 2, problems
        assert "lib.rs:1: invalid tier `// Tier 0`" in joined, joined
        assert "lib.rs:20: invalid tier `// Tier 4`" in joined, joined
        assert "Tier 99" not in joined, joined
        assert "must sit under a" not in joined, joined


def test_isolated_tier3_leaves_and_closed_vault_bot_fences() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        # Previously unlisted Tier 2 subsystem (`channel`) is now closed against
        # `vault`, `board`, `neha_vault`, and `neha_bot`.
        write(
            root,
            "crates/neha-space/src/channel.rs",
            "use crate::vault;\n"
            "use crate::board;\n"
            "use neha_vault::VaultSelection;\n"
            "use neha_bot::run::RunQueue;\n",
        )
        # Isolated Tier 3 leaf `board` may import `neha_bot` and Tier 1-2,
        # but must not import sibling Tier 3 modules (`commands`, `vault`) or `neha_vault`.
        write(
            root,
            "crates/neha-space/src/board.rs",
            "use crate::store;\n"
            "use neha_bot::run::drafts;\n"
            "use crate::commands;\n"
            "use crate::vault;\n"
            "use neha_vault::VaultSelection;\n",
        )
        # Isolated Tier 3 leaf `vault` may import `neha_vault` and Tier 1-2,
        # but must not import sibling Tier 3 modules (`commands`, `board`) or `neha_bot`.
        write(
            root,
            "crates/neha-space/src/vault.rs",
            "use crate::store;\n"
            "use crate::ssh;\n"
            "use neha_vault::VaultSealer;\n"
            "use crate::commands;\n"
            "use crate::board;\n"
            "use neha_bot::run::RunQueue;\n",
        )
        problems = run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        expected = (
            "crates/neha-space/src/channel.rs:1: `channel` must not import `vault`",
            "crates/neha-space/src/channel.rs:2: Tier 2 `channel` must not import `board`",
            "crates/neha-space/src/channel.rs:3: `channel` must not import `neha_vault`",
            "crates/neha-space/src/channel.rs:4: `channel` must not import `neha_bot`",
            "crates/neha-space/src/board.rs:3: isolated Tier 3 leaf `board` must not import Tier 3 `commands`",
            "crates/neha-space/src/board.rs:4: `board` must not import `vault`",
            "crates/neha-space/src/board.rs:5: `board` must not import `neha_vault`",
            "crates/neha-space/src/vault.rs:4: isolated Tier 3 leaf `vault` must not import Tier 3 `commands`",
            "crates/neha-space/src/vault.rs:5: Tier 3 `vault` must not import `board`",
            "crates/neha-space/src/vault.rs:6: `vault` must not import `neha_bot`",
        )
        assert len(problems) == len(expected), problems
        for line in expected:
            assert line in joined, joined
        assert "board.rs:2" not in joined, joined
        assert "vault.rs:3" not in joined, joined


def write_domain_engine_fixture(root: Path) -> None:
    clean_repo(root)
    write(
        root,
        "crates/neha-loop/Cargo.toml",
        '[package]\nname = "neha-loop"\n'
        '[package.metadata.arch]\nlayer = "domain"\n'
        '[dependencies]\nneha = { path = "../neha" }\n'
        '[dev-dependencies]\n'
        'tokio = { version = "1", features = ["macros", "rt-multi-thread"] }\n',
    )
    write(
        root,
        "crates/neha-record/Cargo.toml",
        '[package]\nname = "neha-record"\n'
        '[package.metadata.arch]\nlayer = "domain"\nengine = true\n'
        '[dependencies]\n'
        'neha = { path = "../neha" }\n'
        'tokio = { version = "1", features = ["rt", "sync"] }\n'
        '[dev-dependencies]\n'
        'tokio = { version = "1", features = ["macros", "rt-multi-thread", "sync", "time"] }\n',
    )
    write(
        root,
        "crates/neha-vault/Cargo.toml",
        '[package]\nname = "neha-vault"\n'
        '[package.metadata.arch]\nlayer = "domain"\n'
        '[dependencies]\n'
        'neha = { path = "../neha" }\n'
        'neha-record = { path = "../neha-record" }\n'
        '[dev-dependencies]\n'
        'tokio = { version = "1", features = ["fs", "macros", "rt"] }\n',
    )
    write(
        root,
        "crates/neha-bot/Cargo.toml",
        '[package]\nname = "neha-bot"\n'
        '[package.metadata.arch]\nlayer = "domain"\nengine = true\n'
        '[dependencies]\n'
        'neha = { path = "../neha" }\n'
        'neha-loop = { path = "../neha-loop" }\n'
        'neha-record = { path = "../neha-record" }\n'
        'neha-vault = { path = "../neha-vault" }\n'
        'tokio = { version = "1", features = ["macros", "rt", "sync"] }\n'
        '[dev-dependencies]\n'
        'tokio = { version = "1", features = ["macros", "rt-multi-thread", "test-util"] }\n',
    )


def test_engine_arch_flag_validation() -> None:
    assert "engine" in check_arch.VALID_ARCH_KEYS
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-host/Cargo.toml",
            '[package]\nname = "neha-host"\n'
            '[package.metadata.arch]\nlayer = "app"\nengine = true\n',
        )
        write(
            root,
            "crates/neha-net/Cargo.toml",
            '[package]\nname = "neha-net"\n'
            '[package.metadata.arch]\nlayer = "infra"\nbase = true\nengine = true\n',
        )
        write(
            root,
            "crates/neha-record/Cargo.toml",
            '[package]\nname = "neha-record"\n'
            '[package.metadata.arch]\nlayer = "domain"\nengine = "yes"\n',
        )
        write(
            root,
            "crates/neha-loop/Cargo.toml",
            '[package]\nname = "neha-loop"\n'
            '[package.metadata.arch]\nlayer = "domain"\nengine = true\n',
        )
        problems = run_checks(root)
        joined = "\n".join(problems)
        for crate in ("neha-host", "neha-net"):
            assert (
                f"crates/{crate}/Cargo.toml: `[package.metadata.arch].engine = true` "
                'is only valid on `layer = "domain"`' in joined
            ), joined
        assert (
            "crates/neha-record/Cargo.toml: `[package.metadata.arch].engine` must be a boolean"
            in joined
        ), joined
        assert "crates/neha-loop/Cargo.toml" not in joined, joined
        manifests, _ = check_arch.load_workspace_manifests(root)
        arch, _ = check_arch.parse_arch_metadata(manifests)
        # `engine` stays out of the existing `(layer, api, base)` tuple.
        assert arch["neha-loop"] == ("domain", False, False)
        assert check_arch.parse_engine_crates(manifests) == frozenset({"neha-loop"})


def test_domain_tokio_dependency_rules() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        write_domain_engine_fixture(root)
        # Allowed baseline: engines use only the permitted features; the other
        # domain crates keep tokio in dev-dependencies only.
        problems = run_checks(root)
        assert problems == [], problems

        # A non-engine domain crate may not declare normal/build tokio.
        write(
            root,
            "crates/neha-vault/Cargo.toml",
            '[package]\nname = "neha-vault"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'neha-record = { path = "../neha-record" }\n'
            'tokio = { version = "1", features = ["rt"] }\n',
        )
        problems = run_checks(root)
        joined = "\n".join(problems)
        assert (
            "crates/neha-vault/Cargo.toml: non-engine `domain` crate `neha-vault` must not "
            "declare a normal/build `tokio` dependency" in joined
        ), joined
        assert "crates/neha-record/Cargo.toml: `engine`" not in joined, joined
        assert "crates/neha-bot/Cargo.toml: `engine`" not in joined, joined

        # Target-specific normal tokio dependencies count too.
        write(
            root,
            "crates/neha-vault/Cargo.toml",
            '[package]\nname = "neha-vault"\n'
            '[package.metadata.arch]\nlayer = "domain"\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'neha-record = { path = "../neha-record" }\n'
            "[target.'cfg(unix)'.dependencies]\n"
            'tokio = { version = "1", features = ["rt"] }\n',
        )
        problems = run_checks(root)
        assert (
            "crates/neha-vault/Cargo.toml: non-engine `domain` crate `neha-vault` must not "
            "declare a normal/build `tokio` dependency"
            in "\n".join(problems)
        ), problems

        # An engine crate's direct and transitive normal/build closure may not
        # add a tokio feature outside {macros, rt, sync, time}.
        write_domain_engine_fixture(root)
        write(
            root,
            "crates/neha-record/Cargo.toml",
            '[package]\nname = "neha-record"\n'
            '[package.metadata.arch]\nlayer = "domain"\nengine = true\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'tokio = { version = "1", features = ["rt", "sync", "time", "fs"] }\n',
        )
        problems = run_checks(root)
        joined = "\n".join(problems)
        for crate in ("neha-record", "neha-bot"):
            assert (
                f"crates/{crate}/Cargo.toml: `engine` domain crate `{crate}` must restrict "
                "normal/build `tokio` features to" in joined
            ), joined
        assert "`fs` from neha-record" in joined, joined
        assert "crates/neha-vault/Cargo.toml" not in joined, joined

        # Workspace-inherited tokio features merge into the engine's closure.
        write_domain_engine_fixture(root)
        write(
            root,
            "Cargo.toml",
            "[workspace.dependencies]\n"
            'tokio = { version = "1", features = ["net"] }\n',
        )
        write(
            root,
            "crates/neha-record/Cargo.toml",
            '[package]\nname = "neha-record"\n'
            '[package.metadata.arch]\nlayer = "domain"\nengine = true\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'tokio = { workspace = true, features = ["rt", "sync"] }\n',
        )
        problems = run_checks(root)
        joined = "\n".join(problems)
        assert "`net` from neha-record" in joined, joined
        assert "crates/neha-bot/Cargo.toml: `engine`" in joined, joined

        # A crate feature table cannot forward a disallowed tokio feature.
        (root / "Cargo.toml").unlink()
        write_domain_engine_fixture(root)
        write(
            root,
            "crates/neha-record/Cargo.toml",
            '[package]\nname = "neha-record"\n'
            '[package.metadata.arch]\nlayer = "domain"\nengine = true\n'
            '[features]\nleak = ["tokio/process"]\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'tokio = { version = "1", features = ["rt", "sync"] }\n',
        )
        problems = run_checks(root)
        joined = "\n".join(problems)
        assert "`process` from neha-record" in joined, joined
        assert "crates/neha-bot/Cargo.toml: `engine`" in joined, joined

        # An optional tokio dependency with no `[features]` entry still exposes
        # an implicit Cargo feature and must not bypass the engine check.
        write_domain_engine_fixture(root)
        write(
            root,
            "crates/neha-record/Cargo.toml",
            '[package]\nname = "neha-record"\n'
            '[package.metadata.arch]\nlayer = "domain"\nengine = true\n'
            '[dependencies]\n'
            'neha = { path = "../neha" }\n'
            'tokio = { version = "1", optional = true, features = ["full"] }\n',
        )
        problems = run_checks(root)
        joined = "\n".join(problems)
        assert "`full` from neha-record" in joined, joined
        assert "crates/neha-bot/Cargo.toml: `engine`" in joined, joined

        # Third-party transitive crates in an engine's normal/build closure
        # cannot pull disallowed tokio features even if they are outside
        # HEAVY_IO_CRATES.
        metadata = {
            "workspace_members": ["neha-record-id", "neha-bot-id"],
            "packages": [
                {
                    "id": "neha-record-id",
                    "name": "neha-record",
                    "dependencies": [
                        {"name": "tokio", "kind": None, "features": ["rt", "sync"]},
                        {"name": "third-party-async", "kind": None, "features": []},
                    ],
                    "features": {},
                },
                {
                    "id": "neha-bot-id",
                    "name": "neha-bot",
                    "dependencies": [
                        {"name": "neha-record", "kind": None, "features": []},
                    ],
                    "features": {},
                },
                {
                    "id": "third-party-id",
                    "name": "third-party-async",
                    "dependencies": [
                        {"name": "tokio", "kind": None, "features": ["net"]},
                    ],
                    "features": {"extra": ["tokio/fs"]},
                },
                {
                    "id": "tokio-id",
                    "name": "tokio",
                    "dependencies": [],
                    "features": {"default": []},
                },
            ],
            "resolve": {
                "nodes": [
                    {
                        "id": "neha-record-id",
                        "features": [],
                        "deps": [
                            {"pkg": "tokio-id", "dep_kinds": [{"kind": None}]},
                            {"pkg": "third-party-id", "dep_kinds": [{"kind": None}]},
                        ],
                    },
                    {
                        "id": "neha-bot-id",
                        "features": [],
                        "deps": [
                            {"pkg": "neha-record-id", "dep_kinds": [{"kind": None}]},
                        ],
                    },
                    {
                        "id": "third-party-id",
                        "features": ["extra"],
                        "deps": [
                            {"pkg": "tokio-id", "dep_kinds": [{"kind": None}]},
                        ],
                    },
                    {"id": "tokio-id", "features": ["fs", "net", "rt"], "deps": []},
                ]
            },
        }
        meta_problems = check_arch.check_metadata_graph(
            metadata,
            {
                "neha-record": ("domain", False, False),
                "neha-bot": ("domain", False, False),
            },
            frozenset(),
            engine_crates=frozenset({"neha-record", "neha-bot"}),
        )
        meta_joined = "\n".join(meta_problems)
        assert "`net` from third-party-async" in meta_joined, meta_joined
        assert "`fs` from third-party-async" in meta_joined, meta_joined
        assert "crates/neha-record/Cargo.toml: `engine` domain crate `neha-record`" in meta_joined, meta_joined
        assert "crates/neha-bot/Cargo.toml: `engine` domain crate `neha-bot`" in meta_joined, meta_joined


def test_domain_io_token_fence_allowlist_and_stale_ratchet() -> None:
    token_snippets = (
        ("std::fs", 'let _ = std::fs::metadata("x");'),
        ("std::env", 'let _ = std::env::var_os("X");'),
        ("std::process", "let _ = std::mem::size_of::<std::process::ExitStatus>();"),
        ("tokio::fs", 'let _ = tokio::fs::metadata("x");'),
        ("tokio::net", 'let _ = tokio::net::TcpStream::connect("x");'),
        ("tokio::process", 'let _ = tokio::process::Command::new("x");'),
        ("tokio::time", "let _ = tokio::time::sleep(std::time::Duration::from_secs(1));"),
        ("SystemTime::now", "let _ = std::time::SystemTime::now();"),
        ("Instant::now", "let _ = std::time::Instant::now();"),
        ("Timestamp::now", "let _ = neha::time::Timestamp::now();"),
    )
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha/src/lib.rs",
            "mod production;\nmod conditional;\nmod grouped;\nmod inline_only;\n"
            "mod time;\n"
            "#[cfg(test)]\nmod helper;\n",
        )
        production_body = "".join(
            f"    {snippet}\n" for _, snippet in token_snippets
        )
        write(
            root,
            "crates/neha/src/production.rs",
            "// std::fs and std::env in comments are ignored.\n"
            'pub const NOTE: &str = "std::fs::metadata and tokio::net";\n'
            "pub fn production() {\n"
            f"{production_body}"
            "}\n"
            "#[cfg(feature = \"test-support\")]\n"
            'fn support() { let _ = std::env::var_os("X"); }\n',
        )
        # The single definition file of the clock seam is the only exemption
        # for `Timestamp::now`; another file in the same crate is still flagged.
        write(
            root,
            "crates/neha/src/time.rs",
            "pub fn now() -> neha::time::Timestamp { neha::time::Timestamp::now() }\n",
        )
        write(
            root,
            "crates/neha/src/conditional.rs",
            "#[cfg(any(test, unix))]\n"
            "pub fn unix_production() {\n"
            '    let _ = tokio::net::TcpStream::connect("x");\n'
            "}\n",
        )
        write(
            root,
            "crates/neha/src/grouped.rs",
            "use std::{fs, env};\n",
        )
        write(
            root,
            "crates/neha/src/inline_only.rs",
            "pub fn ok() {}\n"
            "#[cfg(test)]\n"
            "mod inline_tests {\n"
            '    fn t() { let _ = std::fs::metadata("x"); }\n'
            "}\n"
            "#[cfg(feature = \"test-support\")]\n"
            'fn support() { let _ = std::env::var_os("X"); }\n',
        )
        test_only_body = "".join(
            f"pub fn test_helper() {{ {snippet} }}\n" for _, snippet in token_snippets
        )
        write(root, "crates/neha/src/helper.rs", test_only_body)
        write(root, "crates/neha/src/tests/fixture.rs", test_only_body)
        write(root, "crates/neha/src/production_tests.rs", test_only_body)

        problems = run_checks(root, domain_io_allowlist=frozenset())
        joined = "\n".join(problems)
        assert len(problems) == 13, problems
        assert joined.count("crates/neha/src/production.rs:") == 10, joined
        assert joined.count("crates/neha/src/conditional.rs:") == 1, joined
        assert joined.count("crates/neha/src/grouped.rs:") == 2, joined
        for token, _ in token_snippets:
            assert f"must not use `{token}`" in joined, joined
        for ignored in (
            "crates/neha/src/helper.rs",
            "crates/neha/src/tests/fixture.rs",
            "crates/neha/src/production_tests.rs",
            "crates/neha/src/inline_only.rs",
            "crates/neha/src/time.rs",
        ):
            assert ignored not in joined, joined

        allowlist = frozenset(
            [("neha", token, "crates/neha/src/production.rs") for token, _ in token_snippets]
            + [("neha", "tokio::net", "crates/neha/src/conditional.rs")]
            + [
                ("neha", "std::fs", "crates/neha/src/grouped.rs"),
                ("neha", "std::env", "crates/neha/src/grouped.rs"),
            ]
        )
        assert run_checks(root, domain_io_allowlist=allowlist) == []

        stale = allowlist | {
            ("neha", "std::fs", "crates/neha/src/removed.rs"),
            ("neha", "std::fs", "crates/neha/src/helper.rs"),
        }
        problems = run_checks(root, domain_io_allowlist=stale)
        assert len(problems) == 2, problems
        joined = "\n".join(problems)
        assert "stale DOMAIN_IO_ALLOWLIST entry" in joined, joined
        assert "crates/neha/src/removed.rs" in joined, joined
        assert "crates/neha/src/helper.rs" in joined, joined


def test_space_tier_use_aliases_pub_use_reexports_and_transfer_fix() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/src/lib.rs",
            "// Tier 1 (base)\n"
            "mod store;\n"
            "mod home;\n"
            "mod config;\n"
            "mod transfer;\n"
            "pub(crate) use neha_net::net;\n"
            "pub use home::{Home, HomeError as HomeFailure};\n"
            "pub use config::{Config, ConfigError};\n"
            "\n"
            "// Tier 2 (subsystems)\n"
            "mod channel;\n"
            "pub use neha_mcp::plugins;\n"
            "pub(crate) use neha_mcp::package_index;\n"
            "pub use neha_model_client::catalog;\n"
            "\n"
            "// Tier 3 (app)\n"
            "mod commands;\n"
            "mod server;\n"
            "mod space;\n"
            "pub use server::{SpaceServer, ServerError};\n"
            "pub use space::{Running, Startup};\n"
            "pub use neha_record::state::{State, BotView};\n",
        )
        write(
            root,
            "crates/neha-space/src/store.rs",
            "use crate::net;\n"
            "use crate::Home;\n"
            "use crate::Config;\n"
            "use crate::State;\n"
            "use crate::plugins;\n"
            "use crate::catalog;\n"
            "use crate::SpaceServer;\n"
            "use crate::{Home as RootHome, Running};\n"
            "use crate::HomeFailure;\n"
            "use crate::Bogus;\n",
        )
        write(
            root,
            "crates/neha-space/src/transfer.rs",
            "use crate::plugins::digest;\n",
        )
        write(root, "crates/neha-space/src/home.rs", "pub fn ok() {}\n")
        write(root, "crates/neha-space/src/config.rs", "pub fn ok() {}\n")
        write(
            root,
            "crates/neha-space/src/channel.rs",
            "use crate::net;\nuse crate::plugins;\nuse crate::Home;\n",
        )
        write(
            root,
            "crates/neha-space/src/server.rs",
            "use crate::{plugins, catalog, Home, SpaceServer, State};\n",
        )
        write(root, "crates/neha-space/src/commands.rs", "pub fn ok() {}\n")
        write(root, "crates/neha-space/src/space.rs", "pub fn ok() {}\n")

        tiers, tier_problems = check_arch.parse_neha_space_tiers(
            root / "crates/neha-space/src/lib.rs"
        )
        assert tier_problems == [], tier_problems
        assert tiers["net"] == 1
        assert tiers["plugins"] == 2
        assert tiers["package_index"] == 2
        assert tiers["catalog"] == 2
        assert tiers["store"] == 1
        assert tiers["space"] == 3

        problems = run_checks(root)
        joined = "\n".join(problems)
        assert len(problems) == 6, problems
        assert (
            "crates/neha-space/src/store.rs:5: Tier 1 `store` must not depend upward on "
            "Tier 2 `plugins`" in joined
        ), joined
        assert (
            "crates/neha-space/src/store.rs:6: Tier 1 `store` must not depend upward on "
            "Tier 2 `catalog`" in joined
        ), joined
        assert (
            "crates/neha-space/src/store.rs:7: Tier 1 `store` must not depend upward on "
            "Tier 3 `server`" in joined
        ), joined
        assert (
            "crates/neha-space/src/store.rs:8: Tier 1 `store` must not depend upward on "
            "Tier 3 `space`" in joined
        ), joined
        assert (
            "crates/neha-space/src/store.rs:10: unclassified crate-root target `Bogus`"
            in joined
        ), joined
        assert (
            "crates/neha-space/src/transfer.rs:1: Tier 1 `transfer` must not depend upward "
            "on Tier 2 `plugins`" in joined
        ), joined
        assert "HomeFailure" not in joined, joined
        assert "`State`" not in joined, joined
        assert "home.rs" not in joined and "channel.rs" not in joined, joined

        # The production fix: call the owning external crate directly instead
        # of reusing the Tier 2 alias from Tier 1.
        write(
            root,
            "crates/neha-space/src/transfer.rs",
            "use neha_mcp::plugins::digest;\n",
        )
        problems = run_checks(root)
        joined = "\n".join(problems)
        assert len(problems) == 5, problems
        assert "transfer.rs" not in joined, joined
        assert "Bogus" in joined, joined

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/src/lib.rs",
            "pub use neha_mcp::plugins;\n"
            "// Tier 1 (base)\n"
            "mod store;\n",
        )
        problems = run_checks(root)
        joined = "\n".join(problems)
        assert (
            "top-level use alias module `plugins` must sit under a "
            "`// Tier 1`..`// Tier 3` header" in joined
        ), joined


def test_domain_peer_allowlist_and_cleaned_forbidden_deps() -> None:
    assert check_arch.DOMAIN_PEER_ALLOWLIST == {
        "neha": frozenset(),
        "neha-loop": frozenset({"neha"}),
        "neha-record": frozenset({"neha"}),
        "neha-vault": frozenset({"neha", "neha-record"}),
        "neha-bot": frozenset({"neha", "neha-loop", "neha-record", "neha-vault"}),
    }
    # Domain peer edges now live in DOMAIN_PEER_ALLOWLIST and the domain
    # entries implied by the layer matrix are gone; only infra->domain
    # exclusions and non-domain entries remain.
    for removed in ("neha-loop", "neha-record", "neha-vault", "neha-bot"):
        assert removed not in check_arch.FORBIDDEN_CRATE_DEPS
    assert check_arch.FORBIDDEN_CRATE_DEPS["neha-computer"][0] == {"neha-vault"}
    assert check_arch.FORBIDDEN_CRATE_DEPS["neha-ssh"][0] == {"neha-vault"}
    assert check_arch.FORBIDDEN_CRATE_DEPS["neha-record-sql"][0] == {
        "neha-loop",
        "neha-bot",
        "neha-vault",
    }

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)

        def write_domain(crate: str, deps: tuple[str, ...]) -> None:
            dep_lines = "".join(f'{dep} = {{ path = "../{dep}" }}\n' for dep in deps)
            write(
                root,
                f"crates/{crate}/Cargo.toml",
                f'[package]\nname = "{crate}"\n'
                '[package.metadata.arch]\nlayer = "domain"\n'
                f"[dependencies]\n{dep_lines}",
            )

        write_domain("neha-loop", ("neha",))
        write_domain("neha-record", ("neha",))
        write_domain("neha-vault", ("neha", "neha-record"))
        write_domain("neha-bot", ("neha", "neha-loop", "neha-record", "neha-vault"))
        problems = run_checks(root)
        assert problems == [], problems

        write_domain("neha-loop", ("neha", "neha-vault"))
        write_domain("neha-record", ("neha", "neha-bot"))
        write_domain("neha-vault", ("neha", "neha-record", "neha-loop"))
        problems = run_checks(root)
        joined = "\n".join(problems)
        for src, dst in (
            ("neha-loop", "neha-vault"),
            ("neha-record", "neha-bot"),
            ("neha-vault", "neha-loop"),
        ):
            assert (
                f"crates/{src}/Cargo.toml: `domain` crate `{src}` must not depend on "
                f"peer `domain` crate `{dst}`" in joined
            ), joined
        assert "neha-bot/Cargo.toml" not in joined, joined


def test_event_table_reads_only_in_allowlisted_modules() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        allowed = "crates/neha-record/src/store/projected.rs"
        write(
            root,
            allowed,
            'pub const SQL: &str = "SELECT * FROM events WHERE seq > $1";\n',
        )
        write(
            root,
            "crates/neha-record/src/store/reader/mod.rs",
            "pub fn events_from() {}\n",
        )
        write(
            root,
            "crates/neha-space/src/store.rs",
            'pub const SQL: &str = "SELECT data FROM events WHERE seq = 1";\n',
        )
        write(
            root,
            "crates/neha-space/src/billing.rs",
            "// SELECT * FROM events\n/* JOIN events */\npub fn ok() {}\n"
            "#[cfg(test)]\n"
            'mod tests { const SQL: &str = "SELECT * FROM events"; }\n',
        )
        problems = run_checks(
            root,
            event_read_allowlist=frozenset({
                allowed,
                "crates/neha-record/src/store/reader/mod.rs",
                "crates/neha-space/src/billing.rs",
            }),
        )
        joined = "\n".join(problems)
        assert len(problems) == 2, problems
        assert (
            "crates/neha-space/src/store.rs:1: production code must not read events" in problems[0]
        ), joined
        assert (
            "crates/neha-space/src/billing.rs: EVENT_READ_ALLOWLIST entry is stale" in joined
        ), joined
        assert "crates/neha-record" not in joined, joined


def test_normal_sqlx_boundary_gate() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        # Dev-only SQLx, test-only items, test-support items, and tests/ files
        # are all exempt.
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            "[dependencies]\nneha = { path = '../neha' }\n"
            "[dev-dependencies]\n"
            'sqlx = { version = "0.9", features = ["runtime-tokio", "sqlite"] }\n',
        )
        write(
            root,
            "crates/neha-space/src/lib.rs",
            "// Tier 1 (base)\nmod store;\n\n"
            "// Tier 2 (subsystems)\nmod billing;\nmod channel;\nmod ssh;\nmod workers;\n\n"
            "// Tier 3 (app)\nmod commands;\nmod board;\nmod vault;\nmod server;\nmod space;\n",
        )
        write(
            root,
            "crates/neha-space/src/store.rs",
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    fn probe() { let _ = sqlx::query(\"SELECT 1\"); }\n"
            "}\n"
            "#[cfg(feature = \"test-support\")]\n"
            "pub fn fixture() { let _ = sqlx::query(\"SELECT 1\"); }\n"
            "#[cfg(any(test, feature = \"test-support\"))]\n"
            "pub fn both() { let _ = sqlx::query(\"SELECT 1\"); }\n",
        )
        write(
            root,
            "crates/neha-space/src/tests/probe.rs",
            "pub fn probe() { let _ = sqlx::query(\"SELECT 1\"); }\n",
        )
        assert check_arch.check_no_normal_sqlx(root) == []

        # Allowed crates may own normal SQLx and name it in production source.
        write(
            root,
            "crates/neha-record-sql/Cargo.toml",
            '[package]\nname = "neha-record-sql"\n'
            "[package.metadata.arch]\nlayer = \"infra\"\n"
            '[dependencies]\nsqlx = "0.9"\n',
        )
        write(root, "crates/neha-record-sql/src/lib.rs", "pub use sqlx::Row;\n")
        assert check_arch.check_no_normal_sqlx(root) == []

        # Normal/build dependencies (including renamed and target-specific
        # declarations), feature forwarding (including aliases), and
        # production source tokens are all rejected.
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n'
            '[package.metadata.arch]\nlayer = "app"\n'
            "[features]\n"
            'postgres = ["dep:db", "db/postgres", "sqlx/uuid"]\n'
            'db_feature = ["postgres"]\n'
            "[dependencies]\n"
            "neha = { path = '../neha' }\n"
            'db = { package = "sqlx", version = "0.9" }\n'
            "[build-dependencies]\n"
            'sqlx = "0.9"\n'
            "[target.'cfg(unix)'.dependencies]\n"
            'other = { package = "sqlx", version = "0.9" }\n',
        )
        write(
            root,
            "crates/neha-space/src/store.rs",
            "pub fn probe() { let _ = sqlx::query(\"SELECT 1\"); }\n",
        )
        problems = check_arch.check_no_normal_sqlx(root)
        joined = "\n".join(problems)
        assert (
            "crates/neha-space/Cargo.toml: normal/build dependency `db` on `sqlx` is not allowed"
            in joined
        ), joined
        assert (
            "crates/neha-space/Cargo.toml: normal/build dependency `other` on `sqlx` is not allowed"
            in joined
        ), joined
        assert "feature `postgres` forwards to `sqlx`" in joined, joined
        assert "feature `db_feature` forwards to `sqlx`" in joined, joined
        assert (
            "crates/neha-space/src/store.rs:1: production code of `neha-space` names `sqlx`"
            in joined
        ), joined
        assert "names `sqlx`" in joined, joined
        # The gate is wired into run_checks.
        assert any(
            "normal/build dependency `db` on `sqlx`" in problem
            for problem in run_checks(root, frozenset(), frozenset())
        )




def seed_command_modules(root: Path) -> None:
    """Writes one placeholder for every classified top-level command module.

    The domain fence fails closed on unclassified and stale entries, so tests
    that exercise a minimal `commands/` tree start from the complete real
    classification and then override or delete the modules under test.
    """
    for name in sorted(
        set(check_arch.COMMAND_DOMAIN_MODULES) | set(check_arch.COMMAND_SHARED_MODULES)
    ):
        write(root, f"crates/neha-space/src/commands/{name}.rs", "pub fn ok() {}\n")


def test_command_domain_fence_rejects_cross_domain_imports() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        seed_command_modules(root)
        write(root, "crates/neha-space/src/commands.rs", "mod board;\nmod computers;\n")
        write(root, "crates/neha-space/src/commands/board.rs", "pub fn ok() {}\n")
        write(root, "crates/neha-space/src/commands/computers.rs", "pub fn ok() {}\n")
        assert run_checks(root) == []

        # A direct cross-domain import fails, whichever way it is spelled.
        write(
            root,
            "crates/neha-space/src/commands/board.rs",
            "use crate::commands::computers::thing;\n",
        )
        problems = run_checks(root)
        assert len(problems) == 1, problems
        assert (
            "commands/board.rs:1: commands::board must not import commands::computers (computers)"
            in problems[0]
        ), problems[0]
        write(
            root,
            "crates/neha-space/src/commands/board.rs",
            "use super::computers::thing;\n",
        )
        assert len(run_checks(root)) == 1
        # Grouped imports and inline qualified paths count the same.
        write(
            root,
            "crates/neha-space/src/commands/board.rs",
            "use crate::commands::{board, computers};\n"
            "pub fn f() -> u8 { crate::commands::computers::thing() }\n",
        )
        problems = run_checks(root)
        assert len(problems) == 2, problems
        assert all("commands::board must not import commands::computers" in p for p in problems)
        # Support modules, local modules, and same-domain imports are free.
        write(
            root,
            "crates/neha-space/src/commands/board.rs",
            "use crate::commands::context::Core;\n"
            "use crate::commands::plane;\n"
            "use super::board::helper;\n"
            "use self::helper;\n"
            "use crate::store;\n",
        )
        assert run_checks(root) == []

        # Nested files resolve `super::` hops to `commands`.
        write(
            root,
            "crates/neha-space/src/commands/board/tasks.rs",
            "use super::super::computers::thing;\n",
        )
        write(
            root,
            "crates/neha-space/src/commands/computers.rs",
            "mod board;\n",
        )
        write(
            root,
            "crates/neha-space/src/commands/computers/board/nested/leaf.rs",
            "use super::super::super::super::board::thing;\n",
        )
        problems = run_checks(root)
        assert len(problems) == 2, problems
        assert (
            "commands/board/tasks.rs:1: commands::board must not import commands::computers"
            in problems[0]
        ), problems[0]
        assert (
            "commands/computers/board/nested/leaf.rs:1: commands::computers must not import commands::board"
            in problems[1]
        ), problems[1]

        # Comments, strings, and test-only items never make an edge.
        write(root, "crates/neha-space/src/commands/board/tasks.rs", "use super::super::board::thing;\n")
        write(root, "crates/neha-space/src/commands/computers/board/nested/leaf.rs", "pub fn ok() {}\n")
        write(
            root,
            "crates/neha-space/src/commands/computers.rs",
            "// use crate::commands::board::thing;\n"
            "const TIP: &str = \"crate::commands::board::thing\";\n"
            "#[cfg(test)]\nuse crate::commands::board::thing;\n"
            "#[cfg(test)]\nmod tests;\n",
        )
        write(root, "crates/neha-space/src/commands/computers/tests.rs", "use crate::commands::board::thing;\n")
        write(
            root,
            "crates/neha-space/src/commands/board.rs",
            "pub fn ok() {}\n",
        )
        assert run_checks(root) == []


def test_endpoint_paths_use_the_shared_contract() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        router = "crates/neha-space/src/server/startup.rs"
        write(root, router, '''Router::new()
            .route(ep::ME, get(me))
            .route("/healthz", get(health))
            .route("/api/{*rest}", any(fallback))
            .route(
                "/api/screens/{bot}", get(screen))
        ''')
        write(root, "ui/src/test/fixture.ts", 'const fake = "/api/me";')
        write(root, "ui/src/test/fixture.test.ts", 'const fake = "/api/me";')
        write(root, "ui/src/generated/endpoints.ts", 'const me = "/api/me";')
        write(
            root,
            "ui/src/client.tsx",
            'fetch(spaceEndpoints.me);\n'
            'fetch(`/api/screens/${bot}`);\n'
            'import { type Bot } from "@/shared/api/wire";\n'
            'const ws = `wss://${host}/api/screens/${bot}`;\n'
            'const base_url = `${base}/api/me`;\n'
            'const absolute = "https://neha.example/api/me";\n'
            "// `/api/commented`\n"
            "const node = <div>text</div>; // `/api/commented-jsx`\n"
            "const split = `${host\n}/api/split`;\n",
        )
        write(
            root,
            "crates/neha-app/src/host.rs",
            'pub fn f(url: &str) { format!("{url}/api/host/me"); }\n'
            "#[cfg(test)]\n"
            "mod tests {\n"
            '    const PATH: &str = "/api/host/me";\n'
            "}\n"
            '// "/api/host/commented"\n'
            'pub fn g() { let _ = "/api/host/raw"; }\n',
        )
        write(
            root,
            "crates/neha-app/src/cli/deployment_doctor.rs",
            'pub fn hint() -> String { format!("/api/host/config returned HTTP 500") }\n',
        )
        for relative in check_arch.NEHA_APP_REQUEST_FILES:
            if relative != "crates/neha-app/src/host.rs":
                write(root, relative, "pub fn ok() {}\n")
        write(root, "crates/neha-computer-daemon/src/daemon/mod.rs", "pub fn ok() {}\n")
        write(root, "apps/desktop/src/generated/endpoints.js", 'const x = "/api/host/config";\n')
        write(
            root,
            "apps/desktop/src/client.js",
            '// "/api/host/commented"\n'
            'const bad = "/api/host/config";\n'
            'const tpl = `${origin}/api/space/bootstrap`;\n',
        )
        write(
            root,
            "apps/android/android/app/src/main/java/ai/neha/android/Endpoints.java",
            'class Endpoints { static final String CONFIG = "/api/host/config"; }\n',
        )
        write(
            root,
            "apps/android/android/app/src/main/java/ai/neha/android/Client.java",
            '/** Calls {@code GET /api/host/config}. */\n'
            'class Client {\n'
            '    String a = "/api/host/config";\n'
            '    // String ok = "/api/host/commented";\n'
            '    String b = "https://neha.example/api/space/bootstrap";\n'
            '    String c = String.format("%s/api/host/spaces", origin);\n'
            '}\n',
        )
        errors = check_arch.check_endpoint_paths(root)
        assert len(errors) == 14, errors
        assert errors[0].startswith(f"{router}:5:"), errors
        assert errors[1].startswith("ui/src/client.tsx:2:"), errors
        assert errors[2].startswith("ui/src/client.tsx:4:"), errors
        assert errors[3].startswith("ui/src/client.tsx:5:"), errors
        assert errors[4].startswith("ui/src/client.tsx:6:"), errors
        assert errors[5].startswith("ui/src/client.tsx:9:"), errors
        assert errors[6].startswith("ui/src/test/fixture.ts:1:"), errors
        assert errors[7].startswith("apps/desktop/src/client.js:2:"), errors
        assert errors[8].startswith("apps/desktop/src/client.js:3:"), errors
        assert errors[9].startswith(
            "apps/android/android/app/src/main/java/ai/neha/android/Client.java:3:"
        ), errors
        assert errors[10].startswith(
            "apps/android/android/app/src/main/java/ai/neha/android/Client.java:5:"
        ), errors
        assert errors[11].startswith(
            "apps/android/android/app/src/main/java/ai/neha/android/Client.java:6:"
        ), errors
        assert errors[12].startswith("crates/neha-app/src/host.rs:1:"), errors
        assert errors[13].startswith("crates/neha-app/src/host.rs:7:"), errors


def test_endpoint_paths_scan_the_computer_daemon_and_require_listed_files() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        write(
            root,
            "crates/neha-computer-daemon/src/daemon/bot.rs",
            'pub fn a(base: &str) -> String { format!("{base}/api/bot/tasks") }\n'
            '// "/api/bot/commented"\n'
            "#[cfg(test)]\n"
            "mod tests {\n"
            '    const PATH: &str = "/api/bot/tasks";\n'
            "}\n",
        )
        write(
            root,
            "crates/neha-computer-daemon/src/daemon/channel.rs",
            "pub fn ok() {}\n",
        )
        errors = check_arch.check_endpoint_paths(root)
        assert any(
            error.startswith("crates/neha-computer-daemon/src/daemon/bot.rs:1:")
            for error in errors
        ), errors
        assert not any("daemon/bot.rs:3" in error or "daemon/bot.rs:6" in error for error in errors), errors
        missing = [
            error
            for error in errors
            if "NEHA_APP_REQUEST_FILES lists a missing request-building file" in error
        ]
        assert len(missing) == len(check_arch.NEHA_APP_REQUEST_FILES), errors
        assert any("apps/desktop/src: missing Desktop source directory" in error for error in errors), errors
        assert any(
            "apps/android/android/app/src/main/java: missing Android source directory" in error
            for error in errors
        ), errors

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        for path in (root / "crates/neha-computer-daemon/src/daemon").rglob("*"):
            path.unlink()
        (root / "crates/neha-computer-daemon/src/daemon").rmdir()
        errors = check_arch.check_endpoint_paths(root)
        assert any(
            "crates/neha-computer-daemon/src/daemon: missing Computer daemon directory" in error
            for error in errors
        ), errors


def test_command_domain_fence_allowlist_only_shrinks() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        seed_command_modules(root)
        write(root, "crates/neha-space/src/commands.rs", "mod board;\nmod computers;\n")
        write(root, "crates/neha-space/src/commands/computers.rs", "pub fn ok() {}\n")
        write(
            root,
            "crates/neha-space/src/commands/board.rs",
            "use crate::commands::computers::thing;\n",
        )
        allow = frozenset({("board", "computers"), ("board", "runs")})
        problems = run_checks(root, command_domain_allowlist=allow)
        assert len(problems) == 1, problems
        assert (
            "stale COMMAND_CROSS_DOMAIN_ALLOWLIST entry ('board', 'runs')" in problems[0]
        ), problems[0]
        assert run_checks(root, command_domain_allowlist=frozenset({("board", "computers")})) == []
        # Keep shrinking the remaining orchestration edges.
        assert len(check_arch.COMMAND_CROSS_DOMAIN_ALLOWLIST) <= 6
        assert check_arch.COMMAND_DOMAIN_MODULES['space_info'] == 'accounts'
        for source, target in check_arch.COMMAND_CROSS_DOMAIN_ALLOWLIST:
            assert source in check_arch.COMMAND_DOMAIN_MODULES.values(), (source, target)
            assert target in check_arch.COMMAND_DOMAIN_MODULES.values(), (source, target)
            assert source != target, (source, target)
        # Every domain the router dispatches to is mapped.
        assert set(check_arch.COMMAND_DOMAIN_MODULES.values()) == {
            "accounts", "approvals", "attention", "automation", "board", "bots", "chats",
            "computers", "mcp", "memory", "page", "plugins", "preferences", "providers",
            "runs", "skill", "vault",
        }
        assert set(check_arch.COMMAND_DOMAIN_MODULES).isdisjoint(
            check_arch.COMMAND_SHARED_MODULES
        )
        assert {"dispatch", "management", "plane", "webhook"} <= check_arch.COMMAND_SHARED_MODULES
        assert "mcp_url_plugin" not in check_arch.COMMAND_SHARED_MODULES
        assert len(check_arch.COMMAND_SHARED_MODULES) == 23


def test_command_domain_fence_requires_explicit_classification() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        seed_command_modules(root)
        assert run_checks(root) == []

        # A new top-level module cannot escape the domain fence silently.
        write(root, "crates/neha-space/src/commands/new_domain.rs", "pub fn ok() {}\n")
        problems = run_checks(root)
        assert len(problems) == 1, problems
        assert (
            "crates/neha-space/src/commands/new_domain.rs: unclassified command module; "
            "add 'new_domain' to COMMAND_DOMAIN_MODULES or COMMAND_SHARED_MODULES"
        ) in problems[0], problems

        # Directory modules are classified the same way.
        write(root, "crates/neha-space/src/commands/new_area/mod.rs", "pub fn ok() {}\n")
        problems = run_checks(root)
        assert len(problems) == 2, problems
        assert any("commands/new_area: unclassified command module" in p for p in problems), problems

        # Stale domain and shared entries fail too.
        (root / "crates/neha-space/src/commands/new_domain.rs").unlink()
        shutil.rmtree(root / "crates/neha-space/src/commands/new_area")
        (root / "crates/neha-space/src/commands/vault.rs").unlink()
        (root / "crates/neha-space/src/commands/plane.rs").unlink()
        problems = run_checks(root)
        assert len(problems) == 2, problems
        assert any("stale COMMAND_DOMAIN_MODULES entry 'vault'" in p for p in problems), problems
        assert any("stale COMMAND_SHARED_MODULES entry 'plane'" in p for p in problems), problems


def test_command_domain_context_fence_rejects_full_context() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        seed_command_modules(root)
        base = "crates/neha-space/src/commands"
        write(root, f"{base}/board.rs", "use super::CommandContext as Ctx;\n")
        write(root, f"{base}/board/tasks.rs", "fn edit(_: &crate::commands::CommandContext<'_>) {}\n")
        problems = run_checks(root)
        assert len(problems) == 2, problems
        assert all(
            "commands::board must not use `CommandContext` or `CommandContextBuilder`" in p
            for p in problems
        ), problems

        # A domain function cannot receive the builder and call build either.
        write(
            root,
            f"{base}/board.rs",
            "fn edit(builder: CommandContextBuilder<'_>) {\n"
            "    let _ = builder.build();\n"
            "}\n",
        )
        write(root, f"{base}/board/tasks.rs", "pub fn ok() {}\n")
        problems = run_checks(root)
        assert len(problems) == 1, problems
        assert (
            "commands::board must not use `CommandContext` or `CommandContextBuilder`"
            in problems[0]
        ), problems

        # The full-context constructors are banned by unique method token,
        # independent of how the receiver is spelled.
        write(
            root,
            f"{base}/board.rs",
            "fn f(plane: &CommandPlane, cp: &CommandPlane) {\n"
            "    let _ = plane.dispatch_context(Id::new());\n"
            "    let _ = cp.dispatch_context(Id::new());\n"
            "    let _ = (plane).dispatch_context_builder(Id::new());\n"
            "    let _ = CommandPlane::dispatch_context_builder(plane, Id::new());\n"
            "}\n",
        )
        write(
            root,
            f"{base}/board/tasks.rs",
            "fn f(plane: &CommandPlane) {\n"
            "    let _ = <CommandPlane>::dispatch_context(plane, Id::new());\n"
            "    let _ = CommandPlane::dispatch_context(plane, Id::new());\n"
            "}\n",
        )
        problems = run_checks(root)
        assert len(problems) == 6, problems
        assert all(
            "must not construct `CommandContext` through `CommandPlane::dispatch_context`" in p
            for p in problems
        ), problems

        # Ordinary `anyhow::Context::context("...")` stays legal, including
        # when the Result variable itself is named `plane`.
        write(
            root,
            f"{base}/board.rs",
            "fn f(result: Result<(), ()>, plane: Result<(), ()>) -> Result<(), ()> {\n"
            '    let _ = result.context("readable context")?;\n'
            '    plane.context("readable context on a Result named plane")?;\n'
            "    Ok(())\n"
            "}\n",
        )
        write(root, f"{base}/board/tasks.rs", "pub fn ok() {}\n")
        assert run_checks(root) == []

        # Shared orchestration still builds the full context; dispatch router
        # files may not, while dispatch/mod.rs stays the facade.
        write(
            root,
            f"{base}/management.rs",
            "use super::CommandContextBuilder;\n"
            "fn f(plane: &CommandPlane, builder: CommandContextBuilder<'_>) {\n"
            "    let _ = plane.dispatch_context(Id::new());\n"
            "    let _ = builder.build();\n"
            "}\n",
        )
        write(root, f"{base}/dispatch/foo.rs", "use super::CommandContext;\n")
        problems = run_checks(root)
        assert len(problems) == 1, problems
        assert (
            "commands/dispatch/foo.rs:1: commands::dispatch must not use `CommandContext` or "
            "`CommandContextBuilder`" in problems[0]
        ), problems
        write(
            root,
            f"{base}/dispatch/foo.rs",
            "fn f(builder: CommandContextBuilder) { let _ = builder.build(); }\n",
        )
        problems = run_checks(root)
        assert len(problems) == 1, problems
        assert (
            "commands/dispatch/foo.rs:1: commands::dispatch must not use `CommandContext` or "
            "`CommandContextBuilder`" in problems[0]
        ), problems
        write(
            root,
            f"{base}/dispatch/foo.rs",
            "fn f(cp: &CommandPlane) { let _ = cp.dispatch_context(Id::new()); }\n",
        )
        problems = run_checks(root)
        assert len(problems) == 1, problems
        assert (
            "commands/dispatch/foo.rs:1: commands::dispatch must not construct `CommandContext` "
            "through `CommandPlane::dispatch_context`" in problems[0]
        ), problems
        write(root, f"{base}/dispatch/foo.rs", "pub(super) async fn dispatch() {}\n")
        write(root, f"{base}/dispatch/mod.rs", "use super::CommandContext;\n")
        assert run_checks(root) == []

        write(
            root,
            f"{base}/board.rs",
            '#[cfg(test)]\nfn test(_: &CommandContext, _: &CommandContextBuilder) {}\n',
        )
        write(root, f"{base}/board/tasks.rs", "pub fn ok() {}\n")
        assert run_checks(root) == []


def main() -> int:
    # Discover every parameterless `test_*` function in this module instead of
    # keeping a second hand-maintained registration list that new cases can
    # silently miss. Only local definitions lack parameters; helper functions
    # do not use the `test_` prefix.
    tests = [
        fn
        for name, fn in globals().items()
        if name.startswith("test_") and callable(fn)
    ]
    for test in tests:
        test()
    print(f"ok: {len(tests)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
