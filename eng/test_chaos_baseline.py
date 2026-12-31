#!/usr/bin/env python3
"""Regression tests for the chaos N-1 baseline generator."""

from __future__ import annotations

import importlib.util
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPT = REPO_ROOT / "eng" / "chaos_baseline.py"


def load_module(root: Path):
    spec = importlib.util.spec_from_file_location("chaos_baseline", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    module.ROOT = root
    return module


class BaselineGeneratorTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name) / "repo"
        self.remote = Path(self.tmp.name) / "remote.git"
        self.root.mkdir()
        self._git("init", "-q", "-b", "main")
        self._git("config", "user.email", "test@example.com")
        self._git("config", "user.name", "test")
        (self.root / "crates/neha-space/src").mkdir(parents=True)
        (self.root / "eng").mkdir()
        shutil.copy(SCRIPT, self.root / "eng" / "chaos_baseline.py")

        self._write_schema(37)
        self._commit("schema 37")
        self.older = self._sha("HEAD")

        self._write_schema(38)
        self._commit("schema 38")
        self.base = self._sha("HEAD")

        self._write_schema(39)
        self._commit("schema 39")

        # A later schema.rs edit keeps schema 39; it must not be mistaken for
        # the commit whose parent is the N-1 schema.
        (self.root / "crates/neha-space/src/schema.rs").write_text(
            "// later edit\npub const SCHEMA_VERSION: i64 = 39;\n", encoding="utf-8"
        )
        self._commit("later edit")

        self._git("init", "-q", "--bare", str(self.remote))
        self._git("remote", "add", "origin", str(self.remote))
        self._git("push", "-q", "origin", "main")
        self._git("fetch", "-q", "origin", "main")
        self.module = load_module(self.root)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def _git(self, *args: str) -> None:
        subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)

    def _write_schema(self, version: int) -> None:
        (self.root / "crates/neha-space/src/schema.rs").write_text(
            f"pub const SCHEMA_VERSION: i64 = {version};\n", encoding="utf-8"
        )

    def _commit(self, message: str) -> None:
        self._git("add", ".")
        self._git("commit", "-q", "-m", message)

    def _sha(self, rev: str) -> str:
        return subprocess.check_output(
            ["git", "rev-parse", rev], cwd=self.root, text=True
        ).strip()

    def test_finds_the_bump_parent_not_a_later_edit(self) -> None:
        self.assertEqual(self.module.find_baseline(39), self.base)

    def test_refreshes_a_stale_origin_main(self) -> None:
        # Without the fetch, origin/main is schema 37, not the N-1 parent 38.
        self._git("update-ref", "refs/remotes/origin/main", self.older)
        self.assertEqual(self.module.find_baseline(39), self.base)

    def test_single_branch_clone_fetches_main(self) -> None:
        self._git("branch", "feature")
        feature = Path(self.tmp.name) / "feature"
        subprocess.run(
            [
                "git",
                "clone",
                "-q",
                "--single-branch",
                "--branch",
                "feature",
                f"file://{self.root}",
                str(feature),
            ],
            check=True,
        )
        module = load_module(feature)
        self.assertEqual(module.find_baseline(39), self.base)

    def test_refuses_a_shallow_clone(self) -> None:
        shallow = Path(self.tmp.name) / "shallow"
        subprocess.run(
            ["git", "clone", "-q", "--depth=1", f"file://{self.root}", str(shallow)],
            check=True,
        )
        module = load_module(shallow)
        with self.assertRaisesRegex(module.BaselineError, "full history"):
            module.find_baseline(39)


class MovedSchemaPathTest(unittest.TestCase):
    """The schema moved from neha-space to neha-record-sql."""

    OLD = "crates/neha-space/src/schema.rs"
    NEW = "crates/neha-record-sql/src/schema.rs"

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name) / "repo"
        self.remote = Path(self.tmp.name) / "remote.git"
        self.root.mkdir()
        self._git("init", "-q", "-b", "main")
        self._git("config", "user.email", "test@example.com")
        self._git("config", "user.name", "test")
        (self.root / "crates/neha-space/src").mkdir(parents=True)
        (self.root / "eng").mkdir()
        shutil.copy(SCRIPT, self.root / "eng" / "chaos_baseline.py")

        self.host = self.root / "crates/neha-host/src/lib.rs"
        self.host.parent.mkdir(parents=True)
        self._write_host(22)
        self._write_old(37)
        self._commit("schema 37")
        self.older = self._sha("HEAD")

        self._write_old(38)
        self._commit("schema 38")

        # The schema file moves while the version stays 38.
        destination = self.root / self.NEW
        destination.parent.mkdir(parents=True)
        (self.root / self.OLD).rename(destination)
        self._commit("move schema into neha-record-sql")
        self.baseline = self._sha("HEAD")

        self._write_new(39)
        self._commit("schema 39")

        # A later edit keeps schema 39; it must not be mistaken for the bump.
        (self.root / self.NEW).write_text(
            "// later edit\npub const SCHEMA_VERSION: i64 = 39;\n", encoding="utf-8"
        )
        self._commit("later edit")

        self._git("init", "-q", "--bare", str(self.remote))
        self._git("remote", "add", "origin", str(self.remote))
        self._git("push", "-q", "origin", "main")
        self._git("fetch", "-q", "origin", "main")
        self.module = load_module(self.root)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def _git(self, *args: str) -> None:
        subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)

    def _write_host(self, version: int) -> None:
        self.host.write_text(f"pub const HOST_SCHEMA_VERSION: i64 = {version};\n", encoding="utf-8")

    def _write_old(self, version: int) -> None:
        (self.root / self.OLD).write_text(
            f"pub const SCHEMA_VERSION: i64 = {version};\n", encoding="utf-8"
        )

    def _write_new(self, version: int) -> None:
        (self.root / self.NEW).write_text(
            f"pub const SCHEMA_VERSION: i64 = {version};\n", encoding="utf-8"
        )

    def _commit(self, message: str) -> None:
        self._git("add", ".")
        self._git("commit", "-q", "-m", message)

    def _sha(self, rev: str) -> str:
        return subprocess.check_output(
            ["git", "rev-parse", rev], cwd=self.root, text=True
        ).strip()

    def test_current_schema_reads_the_new_path(self) -> None:
        self.assertEqual(self.module.current_schema(), 39)

    def test_find_baseline_across_the_move(self) -> None:
        self.assertEqual(self.module.find_baseline(39), self.baseline)

    def test_schema_at_falls_back_for_old_commits(self) -> None:
        self.assertEqual(self.module.schema_at(self.older), 37)
        self.assertEqual(self.module.schema_at(self.baseline), 38)

    def test_host_only_bumps_keep_the_actual_host_of_the_space_baseline(self) -> None:
        self.module.update()
        for version in (22, 23, 24):
            if version != 22:
                self._write_host(version)
                self._commit(f"Host schema {version}")
            self.assertEqual(self.module.validate(), (38, 22, self.baseline))
        self.module.write_lock(38, 23, self.baseline)
        with self.assertRaisesRegex(self.module.BaselineError, "has Host schema 22"):
            self.module.validate()

    def test_check_and_update_refuse_an_incompatible_host(self) -> None:
        self.module.update()
        # Uncommitted working-tree Host bumps are validated immediately,
        # matching current_schema().
        self._write_host(25)
        with self.assertRaisesRegex(self.module.BaselineError, "outside the supported range"):
            self.module.validate()
        for version in (21, 25):
            self._write_host(version)
            self._commit(f"Host schema {version}")
            for command in (self.module.validate, self.module.update):
                with self.assertRaisesRegex(self.module.BaselineError, "outside the supported range"):
                    command()


class DomainSchemaFallbackTest(unittest.TestCase):
    """An existing domain schema file without the constant still falls back."""

    def test_domain_file_without_constant_falls_back_to_record_sql(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            subprocess.run(["git", "init", "-q", "-b", "main"], cwd=root, check=True)
            subprocess.run(["git", "config", "user.email", "test@example.com"], cwd=root, check=True)
            subprocess.run(["git", "config", "user.name", "test"], cwd=root, check=True)
            (root / "crates/neha/src").mkdir(parents=True)
            (root / "crates/neha-record-sql/src").mkdir(parents=True)
            (root / "eng").mkdir()
            shutil.copy(SCRIPT, root / "eng" / "chaos_baseline.py")
            (root / "crates/neha/src/schema.rs").write_text(
                "// moved constant is a re-export here\npub use crate::other::*;\n",
                encoding="utf-8",
            )
            (root / "crates/neha-record-sql/src/schema.rs").write_text(
                "pub const SCHEMA_VERSION: i64 = 46;\n", encoding="utf-8"
            )
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            subprocess.run(["git", "commit", "-q", "-m", "schema"], cwd=root, check=True)
            module = load_module(root)
            self.assertEqual(module.current_schema(), 46)
            self.assertEqual(module.schema_at("HEAD"), 46)

    def test_host_schema_prefers_domain_and_falls_back_to_host_crate(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            subprocess.run(["git", "init", "-q", "-b", "main"], cwd=root, check=True)
            subprocess.run(["git", "config", "user.email", "test@example.com"], cwd=root, check=True)
            subprocess.run(["git", "config", "user.name", "test"], cwd=root, check=True)
            (root / "crates/neha/src").mkdir(parents=True)
            (root / "crates/neha-host/src").mkdir(parents=True)
            (root / "eng").mkdir()
            shutil.copy(SCRIPT, root / "eng" / "chaos_baseline.py")

            # Historical baseline commit: HOST_SCHEMA_VERSION lives in neha-host.
            (root / "crates/neha/src/schema.rs").write_text(
                "pub const SCHEMA_VERSION: i64 = 46;\n", encoding="utf-8"
            )
            (root / "crates/neha-host/src/lib.rs").write_text(
                "pub const HOST_SCHEMA_VERSION: i64 = 23;\n", encoding="utf-8"
            )
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            subprocess.run(["git", "commit", "-q", "-m", "baseline"], cwd=root, check=True)
            baseline = subprocess.check_output(
                ["git", "rev-parse", "HEAD"], cwd=root, text=True
            ).strip()

            # Current checkout: HOST_SCHEMA_VERSION moved to neha::schema and is re-exported.
            (root / "crates/neha/src/schema.rs").write_text(
                "pub const SCHEMA_VERSION: i64 = 47;\n"
                "pub const HOST_SCHEMA_VERSION: i64 = 24;\n",
                encoding="utf-8",
            )
            (root / "crates/neha-host/src/lib.rs").write_text(
                "pub use neha::schema::HOST_SCHEMA_VERSION;\n", encoding="utf-8"
            )
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            subprocess.run(["git", "commit", "-q", "-m", "move host schema"], cwd=root, check=True)

            module = load_module(root)
            self.assertEqual(module.current_host_schema(), 24)
            self.assertEqual(module.host_schema_at("HEAD"), 24)
            self.assertEqual(module.host_schema_at(baseline), 23)
            module.write_lock(46, 23, baseline)
            self.assertEqual(module.validate(), (46, 23, baseline))

    def test_no_fetch_checks_local_rev_and_handles_offline_shallow_clone(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            subprocess.run(["git", "init", "-q", "-b", "main"], cwd=root, check=True)
            subprocess.run(["git", "config", "user.email", "test@example.com"], cwd=root, check=True)
            subprocess.run(["git", "config", "user.name", "test"], cwd=root, check=True)
            (root / "crates/neha/src").mkdir(parents=True)
            (root / "eng").mkdir()
            shutil.copy(SCRIPT, root / "eng" / "chaos_baseline.py")

            (root / "crates/neha/src/schema.rs").write_text(
                "pub const SCHEMA_VERSION: i64 = 46;\n"
                "pub const HOST_SCHEMA_VERSION: i64 = 23;\n",
                encoding="utf-8",
            )
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            subprocess.run(["git", "commit", "-q", "-m", "schema 46"], cwd=root, check=True)
            baseline = subprocess.check_output(
                ["git", "rev-parse", "HEAD"], cwd=root, text=True
            ).strip()

            (root / "crates/neha/src/schema.rs").write_text(
                "pub const SCHEMA_VERSION: i64 = 47;\n"
                "pub const HOST_SCHEMA_VERSION: i64 = 24;\n",
                encoding="utf-8",
            )
            module = load_module(root)
            module.write_lock(46, 23, baseline)
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            subprocess.run(["git", "commit", "-q", "-m", "schema 47"], cwd=root, check=True)

            # With full local history, --no-fetch verifies schema_at(rev) and host_schema_at(rev).
            self.assertEqual(module.validate(fetch=False), (46, 23, baseline))
            module.write_lock(46, 24, baseline)
            with self.assertRaisesRegex(module.BaselineError, "has Host schema 23"):
                module.validate(fetch=False)
            module.write_lock(46, 23, baseline)

            # On a shallow clone with no reachable remote, --no-fetch still checks
            # schema == current - 1 without failing on the missing rev.
            shallow = Path(tmp) / "shallow"
            subprocess.run(
                ["git", "clone", "-q", "--depth=1", f"file://{root}", str(shallow)],
                check=True,
            )
            subprocess.run(["git", "remote", "remove", "origin"], cwd=shallow, check=True)
            shallow_module = load_module(shallow)
            self.assertEqual(shallow_module.validate(fetch=False), (46, 23, baseline))

            # Schema drift is still caught offline without fetching.
            (shallow / "crates/neha/src/schema.rs").write_text(
                "pub const SCHEMA_VERSION: i64 = 48;\n"
                "pub const HOST_SCHEMA_VERSION: i64 = 24;\n",
                encoding="utf-8",
            )
            with self.assertRaisesRegex(shallow_module.BaselineError, "N-1 is 47"):
                shallow_module.validate(fetch=False)


if __name__ == "__main__":
    unittest.main()
