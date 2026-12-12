#!/usr/bin/env python3
"""Self-check for scripts/check_arch.py.

Each synthetic fixture introduces real architectural regressions (or stale
ratchet entries) and proves check_arch.py catches them while accurately
handling Rust comments, strings, char literals, attributes, and #[cfg(...)].
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_arch  # noqa: E402

CHECKER = Path(__file__).resolve().with_name("check_arch.py")


def write(root: Path, relative: str, content: str) -> None:
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def clean_repo(root: Path) -> None:
    write(
        root,
        "crates/neha/Cargo.toml",
        '[package]\nname = "neha"\n[dependencies]\nserde = "1"\n',
    )
    write(
        root,
        "crates/neha-space/Cargo.toml",
        '[package]\nname = "neha-space"\n[dependencies]\nneha = { path = "../neha" }\n',
    )
    write(
        root,
        "crates/neha-space/src/lib.rs",
        "// Tier 1 (shared)\nmod store;\n\n"
        "// Tier 2 (upstream)\nmod billing;\nmod ssh;\nmod vault;\nmod workers;\n\n"
        "// Tier 3 (bot)\nmod bot;\n\n"
        "// Tier 4 (board)\nmod board;\n\n"
        "// Tier 5 (app)\nmod commands;\n",
    )
    write(root, "crates/neha-space/src/store.rs", "pub fn ok() {}\n")
    write(root, "crates/neha-space/src/billing.rs", "use crate::store;\n")
    write(root, "crates/neha-space/src/ssh.rs", "use crate::store;\n")
    write(root, "crates/neha-space/src/vault.rs", "use crate::store;\n")
    write(root, "crates/neha-space/src/workers.rs", "use crate::billing;\n")
    write(root, "crates/neha-space/src/bot.rs", "use crate::vault;\n")
    write(root, "crates/neha-space/src/board.rs", "use crate::bot;\n")
    write(root, "crates/neha-space/src/commands.rs", "use crate::board;\n")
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


def test_clean_repo_and_ignores_tests_comments_strings() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/src/ssh.rs",
            '// crate::vault::secret()\n'
            '/* crate::board::x */\n'
            '#[deprecated(note = "use crate::commands::foo]bar")]\n'
            'pub const MSG: &str = "crate::commands::foo";\n'
            'pub const RAW: &str = r#"crate::vault::bar"#;\n'
            '#[cfg(test)]\n'
            'mod inline_tests {\n'
            '    use crate::vault;\n'
            '    use crate::commands;\n'
            '}\n'
            '#[cfg(all(test, feature = "test-support"))]\n'
            'mod contract;\n',
        )
        write(
            root,
            "crates/neha-space/src/ssh/contract.rs",
            "use crate::commands;\nuse crate::vault;\n",
        )
        problems = check_arch.run_checks(root, frozenset())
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
        problems = check_arch.run_checks(root, frozenset())
        joined = "\n".join(problems)
        assert "Tier 1 `store` must not depend upward on Tier 5 `commands`" in joined, joined


def test_multiline_nested_groups_mod_rs_super_and_char_literals() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        (root / "crates/neha-space/src/bot.rs").unlink()
        write(
            root,
            "crates/neha-space/src/bot/mod.rs",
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
        problems = check_arch.run_checks(root, frozenset())
        joined = "\n".join(problems)
        assert "bot/mod.rs:3: Tier 3 `bot` must not depend upward on Tier 5 `commands`" in joined, joined
        assert "bot/mod.rs:5: Tier 3 `bot` must not import `board`" in joined, joined
        assert "ssh.rs:2: `ssh` must not import `vault`" in joined, joined


def test_forbidden_crate_dependencies_including_renamed_packages() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(
            root,
            "crates/neha-space/Cargo.toml",
            '[package]\nname = "neha-space"\n[dependencies]\n'
            'cp = { package = "neha-host", path = "../neha-host" }\n'
            'kube = "1"\n',
        )
        write(
            root,
            "crates/neha/Cargo.toml",
            '[package]\nname = "neha"\n[dependencies]\nneha-space = { path = "../neha-space" }\n',
        )
        problems = check_arch.run_checks(root, frozenset())
        joined = "\n".join(problems)
        assert "forbidden dependency `neha-host`" in joined, joined
        assert "forbidden dependency `kube`" in joined, joined
        assert "crates/neha/Cargo.toml: forbidden dependency `neha-space`" in joined, joined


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
        problems = check_arch.run_checks(root, frozenset())
        joined = "\n".join(problems)
        assert "control_plane/mod.rs:1: control_plane must not reference `crate::runtime`" in joined, joined
        assert "control_plane/routes.rs:1: control_plane must not reference `crate::runtime`" in joined, joined
        assert "control_plane/routes.rs:2: control_plane must not reference `SpaceServer`" in joined, joined


def test_board_vault_upward_and_billing_cycle() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(root, "crates/neha-space/src/bot.rs", "use crate::board;\nuse crate::commands;\n")
        write(
            root,
            "crates/neha-space/src/ssh.rs",
            "#[cfg(not(test))]\nuse crate::vault;\n",
        )
        write(root, "crates/neha-space/src/billing.rs", "use crate::workers;\n")
        problems = check_arch.run_checks(root, frozenset())
        joined = "\n".join(problems)
        assert "must not import `board`" in joined, joined
        assert "Tier 3 `bot` must not depend upward on Tier 5 `commands`" in joined, joined
        assert "`ssh` must not import `vault`" in joined, joined
        assert "`billing` must not depend on `workers`" in joined, joined


def test_ratchet_allows_known_edge_and_rejects_stale_entry() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_repo(root)
        write(root, "crates/neha-space/src/billing.rs", "use crate::workers;\n")
        allow = frozenset({
            ("crates/neha-space/src/billing.rs", "workers"),
            ("crates/neha-space/src/store.rs", "bot"),
        })
        problems = check_arch.run_checks(root, allow)
        assert len(problems) == 1, problems
        assert "stale NEHA_SPACE_UPWARD_ALLOWLIST entry" in problems[0], problems[0]
        assert "crates/neha-space/src/store.rs" in problems[0], problems[0]


def test_cli_entry_passes_on_real_repo() -> None:
    result = subprocess.run(
        [sys.executable, str(CHECKER)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "architecture checks passed" in result.stdout


def main() -> int:
    tests = (
        test_clean_repo_and_ignores_tests_comments_strings,
        test_cfg_test_field_never_blanks_following_production_code,
        test_multiline_nested_groups_mod_rs_super_and_char_literals,
        test_forbidden_crate_dependencies_including_renamed_packages,
        test_control_plane_isolation_including_super_and_group_imports,
        test_board_vault_upward_and_billing_cycle,
        test_ratchet_allows_known_edge_and_rejects_stale_entry,
        test_cli_entry_passes_on_real_repo,
    )
    for test in tests:
        test()
    print(f"ok: {len(tests)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
