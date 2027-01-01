#!/usr/bin/env python3
"""Self-check for scripts/doctor.py, scripts/install.py, and scripts/ci_changed.py."""

from __future__ import annotations

import json
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

from ci_changed import plan_local_ci, recipes_for_domains
from ci_changes import classify_paths
from doctor import parse_version, read_rust_requirements
from install import (
    binary_artifact_path,
    binary_name,
    install_from_artifacts,
    is_in_path,
    uninstall_from_prefix,
)

SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent


def _write_stub(directory: Path, name: str, output: str, exit_code: int = 0) -> None:
    script = directory / name
    script.write_text(
        f"#!/bin/sh\necho {json.dumps(output)}\nexit {exit_code}\n",
        encoding="utf-8",
    )
    script.chmod(0o755)


def test_doctor_parsers_and_json_contract() -> None:
    assert parse_version("rustc 1.99.0 (abcdef 2026-01-01)") == (1, 99, 0)
    assert parse_version("v24.1.2") == (24, 1, 2)
    assert parse_version("11.3") == (11, 3, 0)
    assert parse_version("no version here") is None

    msrv, channel = read_rust_requirements(ROOT)
    assert msrv >= (1, 95, 0)
    assert channel is not None

    # Use stub binaries in an isolated PATH so this test stays fast, deterministic,
    # and never triggers rustup toolchain downloads on non-Rust CI runners.
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        repo = tmp / "repo"
        repo.mkdir()
        (repo / "Cargo.toml").write_text(
            '[workspace.package]\nrust-version = "1.95"\n',
            encoding="utf-8",
        )
        (repo / "rust-toolchain.toml").write_text(
            '[toolchain]\nchannel = "1.99.0"\n',
            encoding="utf-8",
        )
        fake_bin = tmp / "bin"
        fake_bin.mkdir()
        _write_stub(fake_bin, "rustc", "rustc 1.99.0 (deadbeef 2026-01-01)")
        _write_stub(fake_bin, "cargo", "cargo 1.99.0", exit_code=1)
        _write_stub(fake_bin, "cc", "cc 14.0.0")
        _write_stub(fake_bin, "node", "v24.2.0")
        _write_stub(fake_bin, "pnpm", "11.1.0")
        _write_stub(fake_bin, "python3", "Python 3.12.0")

        env = {"PATH": str(fake_bin)}
        completed = subprocess.run(
            [sys.executable, str(SCRIPTS / "doctor.py"), "--root", str(repo), "--json"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        payload = json.loads(completed.stdout)
        assert completed.returncode == 0
        assert payload["build_ok"] is True
        assert payload["ci_ok"] is False
        by_name = {item["name"]: item for item in payload["checks"]}
        assert by_name["rustc"]["status"] == "ok"
        assert by_name["node"]["status"] == "ok"
        assert by_name["pnpm"]["status"] == "ok"
        assert by_name["just"]["status"] == "missing"
        assert by_name["javac"]["status"] == "missing"
        assert by_name["javac"]["group"] == "ci"

        strict = subprocess.run(
            [sys.executable, str(SCRIPTS / "doctor.py"), "--root", str(repo), "--json", "--strict"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        strict_payload = json.loads(strict.stdout)
        assert strict.returncode == 1
        assert strict_payload["ok"] is False

        # Outdated Node fails build readiness.
        _write_stub(fake_bin, "node", "v20.11.0")
        outdated = subprocess.run(
            [sys.executable, str(SCRIPTS / "doctor.py"), "--root", str(repo), "--json"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        outdated_payload = json.loads(outdated.stdout)
        assert outdated.returncode == 1
        assert outdated_payload["build_ok"] is False
        outdated_by_name = {item["name"]: item for item in outdated_payload["checks"]}
        assert outdated_by_name["node"]["status"] == "outdated"


def test_install_replaces_binary_and_ui_cleanly_and_uninstalls() -> None:
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        repo = tmp / "repo"
        prefix = tmp / "prefix"
        ui_src = repo / "ui" / "dist"
        ui_src.mkdir(parents=True)
        (ui_src / "index.html").write_text("<!doctype html>v1", encoding="utf-8")
        (ui_src / "assets").mkdir()
        (ui_src / "assets" / "old-chunk.js").write_text("old", encoding="utf-8")

        bin_src = binary_artifact_path(repo, "release-fast", env={})
        bin_src.parent.mkdir(parents=True)
        bin_src.write_bytes(b"#!/bin/sh\necho v1\n")

        # Profile mapping and CARGO_TARGET_DIR resolution.
        assert binary_artifact_path(repo, "dev", env={}) == repo / "target" / "debug" / binary_name()
        custom_target = tmp / "custom-target"
        assert (
            binary_artifact_path(repo, "release", env={"CARGO_TARGET_DIR": str(custom_target)})
            == custom_target / "release" / binary_name()
        )

        # First install.
        bin_dest, ui_dest = install_from_artifacts(bin_src, ui_src, prefix)
        assert bin_dest.read_bytes() == b"#!/bin/sh\necho v1\n"
        if os.name != "nt":
            assert stat.S_IMODE(bin_dest.stat().st_mode) & 0o111
        assert (ui_dest / "index.html").read_text(encoding="utf-8") == "<!doctype html>v1"
        assert (ui_dest / "assets" / "old-chunk.js").is_file()

        # Re-install removes stale UI chunks and overwrites binary atomically.
        (ui_src / "index.html").write_text("<!doctype html>v2", encoding="utf-8")
        (ui_src / "assets" / "old-chunk.js").unlink()
        (ui_src / "assets" / "new-chunk.js").write_text("new", encoding="utf-8")
        bin_src.write_bytes(b"#!/bin/sh\necho v2\n")

        install_from_artifacts(bin_src, ui_src, prefix)
        assert bin_dest.read_bytes() == b"#!/bin/sh\necho v2\n"
        assert (ui_dest / "index.html").read_text(encoding="utf-8") == "<!doctype html>v2"
        assert not (ui_dest / "assets" / "old-chunk.js").exists()
        assert (ui_dest / "assets" / "new-chunk.js").is_file()

        # PATH detection.
        assert is_in_path(prefix / "bin", path_env=f"/usr/bin{os.pathsep}{prefix / 'bin'}")
        assert not is_in_path(prefix / "bin", path_env="/usr/bin")

        # Uninstall removes only binary and UI, leaving unrelated files intact.
        unrelated = prefix / "bin" / "other-tool"
        unrelated.write_text("keep", encoding="utf-8")
        removed = uninstall_from_prefix(prefix)
        assert bin_dest in removed and ui_dest in removed
        assert not bin_dest.exists()
        assert not ui_dest.exists()
        assert unrelated.is_file()

        # Refuse installing UI inside an existing NEHA_HOME deployment tree.
        home_prefix = tmp / "existing-home-prefix"
        (home_prefix / "share" / "neha" / "host").mkdir(parents=True)
        try:
            install_from_artifacts(bin_src, ui_src, home_prefix)
        except ValueError as error:
            assert "NEHA_HOME" in str(error)
        else:
            raise AssertionError("expected install into an existing NEHA_HOME directory to fail")

        # Dangling symlink at ui_dest is replaced cleanly and unlinked on uninstall.
        if os.name != "nt":
            sym_prefix = tmp / "sym-prefix"
            (sym_prefix / "share" / "neha").mkdir(parents=True)
            (sym_prefix / "share" / "neha" / "ui").symlink_to(tmp / "dangling-target")
            install_from_artifacts(bin_src, ui_src, sym_prefix)
            assert (sym_prefix / "share" / "neha" / "ui" / "index.html").is_file()
            uninstall_from_prefix(sym_prefix)
            assert not (sym_prefix / "share" / "neha" / "ui").exists()


def test_ci_changed_maps_domains_and_detects_working_tree_edits() -> None:
    assert recipes_for_domains(classify_paths(["docs/install.md"])) == ["checks-docs"]
    assert recipes_for_domains(classify_paths(["ui/src/main.tsx"])) == ["checks-docs", "ui-check"]
    assert recipes_for_domains(classify_paths(["crates/neha/src/lib.rs"])) == [
        "checks-docs",
        "checks-rust",
        "test",
        "test-default-features",
    ]
    assert recipes_for_domains(classify_paths(["crates/neha/src/lib.rs"]), checks_only=True) == [
        "checks-docs",
        "checks-rust",
    ]
    assert recipes_for_domains(classify_paths(["ui/src/generated/surface.ts"])) == [
        "checks-docs",
        "checks-rust",
        "ui-check",
        "test",
        "test-default-features",
    ]
    ffi_paths = ["crates/neha-p2p-ffi/src/lib.rs"]
    assert recipes_for_domains(
        classify_paths(ffi_paths), checks_only=True, changed_paths=ffi_paths
    ) == [
        "checks-docs",
        "checks-rust",
        "checks-android",
        "check-android-ffi-bindings",
    ]
    kt_paths = ["apps/android/android/app/src/main/java/ai/neha/android/p2p/neha_p2p_ffi.kt"]
    assert recipes_for_domains(
        classify_paths(kt_paths), checks_only=True, changed_paths=kt_paths
    ) == [
        "checks-docs",
        "checks-android",
        "check-android-ffi-bindings",
    ]

    with tempfile.TemporaryDirectory() as directory:
        repo = Path(directory)
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.email", "ci@example.com"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.name", "CI"], cwd=repo, check=True)
        (repo / "docs").mkdir()
        (repo / "docs" / "guide.md").write_text("# Guide\n", encoding="utf-8")
        subprocess.run(["git", "add", "docs/guide.md"], cwd=repo, check=True)
        subprocess.run(
            [
                "git",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "-q",
                "-m",
                "init",
            ],
            cwd=repo,
            check=True,
        )

        # Clean tree relative to main -> nothing to run.
        clean = plan_local_ci(repo, base="main")
        assert clean["recipes"] == []

        # Working tree + untracked files are both picked up.
        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=repo, check=True)
        (repo / "ui").mkdir()
        (repo / "ui" / "new.ts").write_text("export const a = 1;\n", encoding="utf-8")
        plan = plan_local_ci(repo, base="main")
        assert plan["changed_paths"] == ["ui/new.ts"]
        assert plan["recipes"] == ["checks-docs", "ui-check"]

        # Missing base ref fails closed to the full local gate.
        missing = plan_local_ci(repo, base="nonexistent-ref")
        assert "checks-rust" in missing["recipes"]
        assert "ui-check" in missing["recipes"]
        assert "check-android-ffi-bindings" in missing["recipes"]
        assert "test" in missing["recipes"]
        assert "test-default-features" in missing["recipes"]


def main() -> int:
    tests = [
        test_doctor_parsers_and_json_contract,
        test_install_replaces_binary_and_ui_cleanly_and_uninstalls,
        test_ci_changed_maps_domains_and_detects_working_tree_edits,
    ]
    for test in tests:
        test()
    print(f"local-dx self-check passed: {len(tests)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
