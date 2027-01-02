#!/usr/bin/env python3
"""Self-check for scripts/check_test_hygiene.py.

Builds tiny synthetic workspaces in temporary directories to verify detection,
exemptions (`thread_local!`, `tokio::task_local!`, immutable `OnceLock`,
ID-keyed `HashMap`/`HashSet`, benign no-op pause stubs, comments/strings),
shrinking exact-match allowlists (including stale-entry failures), and the
`[dev-dependencies]` PostgreSQL/SQLx leak guard.

Run with: PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_check_test_hygiene.py
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_test_hygiene  # noqa: E402

CHECKER = Path(__file__).resolve().with_name("check_test_hygiene.py")


def write(root: Path, rel: str, content: str) -> None:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def test_detects_unkeyed_mutable_test_statics() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/demo/src/lib.rs",
            """
            #[cfg(test)]
            static GLOBAL_FLAG: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);

            #[cfg(feature = "test-support")]
            static GLOBAL_OPT: std::sync::Mutex<Option<String>> =
                std::sync::Mutex::new(None);

            #[cfg(any(test, feature = "test-support"))]
            static GLOBAL_NOTIFY: tokio::sync::Notify = tokio::sync::Notify::const_new();

            #[cfg(any(test, feature = "test-support"))]
            static GLOBAL_BUS: std::sync::LazyLock<tokio::sync::broadcast::Sender<u64>> =
                std::sync::LazyLock::new(|| tokio::sync::broadcast::channel(16).0);

            #[cfg(test)]
            static mut RAW_GLOBAL: usize = 0;

            #[cfg(test)]
            static ALIASED_MUTEX: StdMutex<Option<u64>> = StdMutex::new(None);

            #[cfg(test)]
            static lowercase_rwlock: AsyncRwLock<bool> = AsyncRwLock::const_new(false);

            #[cfg(test)]
            mod tests {
                static INNER_COUNTER: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
            }
            """,
        )
        write(
            root,
            "crates/demo/src/tests.rs",
            """
            static FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            static UNIT_PAUSE: neha_record::pause::PauseMap<()> = PauseMap::new();
            static BY_REQUEST: PauseMap<Id> = PauseMap::new();
            """,
        )
        write(
            root,
            "crates/demo/tests/it/main.rs",
            """
            static IT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            static IT_BY_ID: std::sync::Mutex<std::collections::HashMap<u64, bool>> =
                std::sync::Mutex::new(std::collections::HashMap::new());
            """,
        )
        problems = check_test_hygiene.check_unkeyed_test_statics(root, frozenset())
        joined = "\n".join(problems)
        for name in (
            "GLOBAL_FLAG",
            "GLOBAL_OPT",
            "GLOBAL_NOTIFY",
            "GLOBAL_BUS",
            "RAW_GLOBAL",
            "ALIASED_MUTEX",
            "lowercase_rwlock",
            "INNER_COUNTER",
            "FILE_LOCK",
            "UNIT_PAUSE",
            "IT_LOCK",
        ):
            assert f"`{name}:" in joined, f"missing {name} in:\n{joined}"
        assert len(problems) == 11, problems


def test_exempts_safe_statics_and_non_test_globals() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/demo/src/lib.rs",
            """
            // Production statics are not test globals.
            static PROD_COUNTER: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);

            // Thread-local and task-local test state is isolated.
            #[cfg(test)]
            thread_local! {
                static TL_FLAG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
            }

            #[cfg(any(test, feature = "test-support"))]
            tokio::task_local! {
                static TASK_OVERRIDE: std::sync::Mutex<Option<String>>;
            }

            // Immutable statics and read-only OnceLock/LazyLock/OnceCell are safe.
            #[cfg(test)]
            static IMMUTABLE_FIXTURE: &str = "hello";

            #[cfg(test)]
            static READONLY_ONCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

            #[cfg(test)]
            static READONLY_LAZY: std::sync::LazyLock<Vec<u8>> =
                std::sync::LazyLock::new(|| vec![1, 2, 3]);

            // Identifier-keyed pause/hook maps and sets are safe.
            #[cfg(any(test, feature = "test-support"))]
            static PAUSE_MAP: std::sync::LazyLock<
                std::sync::Mutex<std::collections::HashMap<Id, tokio::sync::Notify>>,
            > = std::sync::LazyLock::new(Default::default);

            #[cfg(feature = "test-support")]
            static FAILED_IDS: std::sync::LazyLock<
                std::sync::Mutex<std::collections::HashSet<Id>>,
            > = std::sync::LazyLock::new(Default::default);

            #[cfg(test)]
            static ORDERED_MAP: std::sync::Mutex<std::collections::BTreeMap<u64, bool>> =
                std::sync::Mutex::new(std::collections::BTreeMap::new());

            #[cfg(test)]
            static ORDERED_SET: std::sync::Mutex<std::collections::BTreeSet<u64>> =
                std::sync::Mutex::new(std::collections::BTreeSet::new());

            // Comments and strings mentioning statics must be ignored.
            // #[cfg(test)] static COMMENTED_OUT: AtomicBool = AtomicBool::new(false);
            #[cfg(test)]
            const SAMPLE: &str = "static IN_STRING: Mutex<Option<u32>> = Mutex::new(None);";
            """,
        )
        problems = check_test_hygiene.check_unkeyed_test_statics(root, frozenset())
        assert problems == [], problems


def test_detects_production_timing_durability_and_security_splits() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/demo/src/lib.rs",
            """
            #[cfg(not(any(test, feature = "test-support")))]
            const RETRY_TIMEOUT: Duration = Duration::from_secs(30);

            #[cfg(not(test))]
            const SQLITE_SYNCHRONOUS: SqliteSynchronous = SqliteSynchronous::Normal;

            fn write_secret(file: &std::fs::File) -> std::io::Result<()> {
                #[cfg(not(any(test, feature = "test-support")))]
                file.sync_all()?;
                Ok(())
            }

            fn hash_params() -> Params {
                #[cfg(not(test))]
                {
                    Params::new(19456, 2, 1, None).unwrap()
                }
                #[cfg(test)]
                {
                    Params::new(8, 1, 1, None).unwrap()
                }
            }

            const NESTED_GRACE: Duration =
                Duration::from_millis(if cfg!(test) { 20 } else { 1_000 });

            fn default_policy() -> Policy {
                Policy {
                    other: Duration::from_secs(1),
                    allow_loopback: cfg!(any(test, feature = "test-support")),
                }
            }

            fn oauth_policy() -> Policy {
                Policy {
                    allow_private_endpoints: cfg!(any(test, feature = "test-support")),
                }
            }

            fn scaled_wait(wait: Duration) -> Duration {
                if cfg!(test) {
                    wait / 50
                } else {
                    wait
                }
            }

            fn restart_floor() -> Duration {
                #[cfg(test)]
                {
                    RESTART_MIN / 100
                }
                #[cfg(not(test))]
                {
                    RESTART_MIN
                }
            }
            """,
        )
        problems = check_test_hygiene.check_production_test_splits(root, frozenset())
        joined = "\n".join(problems)
        expected = (
            "`RETRY_TIMEOUT` touches `Duration`",
            "`SQLITE_SYNCHRONOUS` touches `SQLITE_SYNCHRONOUS`",
            "`write_secret::sync_all` touches `sync_all`",
            "`hash_params::Params::new` touches `Params::new`",
            "`NESTED_GRACE` touches `Duration`",
            "`default_policy::allow_loopback` touches `allow_loopback`",
            "`oauth_policy::allow_private_endpoints` touches `allow_private_endpoints`",
            "`scaled_wait::Duration` touches `Duration`",
            "`restart_floor::Duration` touches `Duration`",
        )
        for item in expected:
            assert item in joined, f"missing {item} in:\n{joined}"
        assert len(problems) == len(expected), problems


def test_exempts_benign_cfg_not_test_stubs_reexports_and_test_files() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/demo/src/lib.rs",
            """
            #[cfg(not(feature = "test-support"))]
            async fn maybe_pause(_id: Id) {}

            #[cfg(not(test))]
            pub(crate) use inner::Thing;

            // Optional test override getters and dead-arg silencers inside
            // `-> Duration` / `-> Option<Duration>` are benign stubs.
            fn optional_override(id: Id) -> Option<std::time::Duration> {
                #[cfg(feature = "test-support")]
                {
                    lookup_override(id)
                }
                #[cfg(not(feature = "test-support"))]
                {
                    let _ = id;
                    None
                }
            }

            fn timeout_with_opt_override(spec: &Spec) -> Duration {
                #[cfg(test)]
                if let Some(delay) = spec.override_delay {
                    return delay;
                }
                #[cfg(not(test))]
                let _ = spec;
                DEFAULT_TIMEOUT
            }

            // Sibling struct field with Duration must not taint an unrelated cfg!(test) field.
            fn make_config() -> Config {
                Config {
                    timeout: Duration::from_secs(5),
                    verbose: cfg!(test),
                }
            }

            // Inside #[cfg(test)], cfg!(test) is already test-only code.
            #[cfg(test)]
            fn helper() -> Duration {
                if cfg!(test) {
                    Duration::from_millis(1)
                } else {
                    Duration::from_secs(1)
                }
            }

            // Comments and strings must not trigger.
            // #[cfg(not(test))] const FAKE: Duration = Duration::from_secs(1);
            const DOC: &str = "if cfg!(test) { Duration::from_secs(1) }";
            """,
        )
        write(
            root,
            "crates/demo/src/tests.rs",
            """
            #[cfg(not(test))]
            const NEVER_COMPILED: Duration = Duration::from_secs(1);
            """,
        )
        problems = check_test_hygiene.check_production_test_splits(root, frozenset())
        assert problems == [], problems


def test_shrinking_allowlists_pass_matching_and_reject_stale_entries() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/demo/src/lib.rs",
            """
            #[cfg(test)]
            static LEGACY: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);

            #[cfg(not(test))]
            const LEGACY_TIMEOUT: Duration = Duration::from_secs(10);
            """,
        )
        exact_statics = frozenset({("crates/demo/src/lib.rs", "LEGACY")})
        exact_splits = frozenset({("crates/demo/src/lib.rs", "LEGACY_TIMEOUT")})
        assert (
            check_test_hygiene.run_checks(root, exact_statics, exact_splits, frozenset())
            == []
        )

        stale_statics = exact_statics | {("crates/demo/src/lib.rs", "REMOVED_STATIC")}
        stale_splits = exact_splits | {("crates/demo/src/lib.rs", "REMOVED_SPLIT")}
        problems = check_test_hygiene.run_checks(
            root, stale_statics, stale_splits, frozenset()
        )
        joined = "\n".join(problems)
        assert "stale UNKEYED_TEST_STATIC_ALLOWLIST entry" in joined, joined
        assert "REMOVED_STATIC" in joined, joined
        assert "stale PRODUCTION_TEST_SPLIT_ALLOWLIST entry" in joined, joined
        assert "REMOVED_SPLIT" in joined, joined
        assert len(problems) == 2, problems


def test_cli_entry_passes_on_clean_repo_and_fails_on_violation() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/demo/src/lib.rs",
            """
            #[cfg(not(test))]
            const BAD_SPLIT: Duration = Duration::from_secs(1);
            """,
        )
        ok = subprocess.run(
            [sys.executable, str(CHECKER), "--root", str(root)],
            capture_output=True,
            text=True,
            check=False,
        )
        assert ok.returncode == 1
        assert "production test-cfg split `BAD_SPLIT`" in ok.stdout
        assert "stale UNKEYED_TEST_STATIC_ALLOWLIST entry" in ok.stdout
        # This synthetic root has no crate manifests, so the default SQLx
        # dev-dependency allowlist also reports its two entries as stale.
        assert "stale DEV_DEP_SQLX_ALLOWLIST entry" in ok.stdout

    # Running against the real workspace root must pass cleanly.
    repo = subprocess.run(
        [sys.executable, str(CHECKER)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert repo.returncode == 0, repo.stdout + repo.stderr


def test_detects_dropped_watch_sends_and_exempts_safe_uses() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/demo/src/lib.rs",
            """
            use tokio::sync::watch;

            struct Svc {
                interval: watch::Sender<u64>,
                shutdown: watch::Sender<bool>,
                renamed_stop: watch::Sender<bool>,
                typed_outcome: watch::Sender<Option<()>>,
                kept: watch::Sender<bool>,
                _kept_rx: watch::Receiver<bool>,
                tx: tokio::sync::mpsc::Sender<u8>,
            }

            impl Svc {
                fn new(tx: tokio::sync::mpsc::Sender<u8>) -> Self {
                    let (shutdown, _) = watch::channel(false);
                    let (local_stop, _) = watch::channel(false);
                    let (kept, _kept_rx) = watch::channel(false);
                    Self {
                        interval: watch::channel(30).0,
                        shutdown,
                        renamed_stop: local_stop,
                        typed_outcome: watch::channel::<Option<()>>(None).0,
                        kept,
                        _kept_rx,
                        tx,
                    }
                }

                fn bad(&self) {
                    let _ = self.interval.send(1);
                    let _ = self.shutdown.send(true);
                    let _ = self.renamed_stop.send(true);
                    let _ = self.typed_outcome.send(Some(()));
                }

                fn good(&self) {
                    self.interval.send_replace(1);
                    self.shutdown.send_replace(true);
                    self.renamed_stop.send_replace(true);
                    self.typed_outcome.send_replace(Some(()));
                    let _ = self.kept.send(true);
                    let _ = self.tx.send(1);
                }
            }

            fn local_bad() {
                let (gate, _) = watch::channel(false);
                let _ = gate.send(true);
                let dot0 = watch::channel::<Option<bool>>(None).0;
                let _ = dot0.send(Some(true));
                let (turbo, _) = watch::channel::<Option<String>>(None);
                let _ = turbo.send(Some("hi".into()));
            }

            fn same_block_shadowing_and_non_struct_delimiters(flag: u8) {
                // Earlier same-name oneshot binding must not be flagged by a later watch binding.
                let (tx, _rx) = tokio::sync::oneshot::channel::<()>();
                let _ = tx.send(());

                let (tx, _) = watch::channel(false);
                // Passing `tx` in calls, tuples, arrays, or block arms must NOT promote
                // `tx` to a struct field and falsely flag `self.tx.send(1)` above.
                match flag {
                    0 => { let _ = (1, tx, 2); }
                    1 => { let _ = [1, tx, 2]; }
                    2 => { spawn_helper(1, tx, 2); }
                    _ => { let _ = { tx }; }
                }
            }
            """,
        )
        write(
            root,
            "crates/demo/tests/it/main.rs",
            """
            use tokio::sync::watch;
            struct Harness { open: watch::Sender<bool> }
            fn make() -> Harness { Harness { open: watch::channel(false).0 } }
            fn bad_test(h: &Harness) { h.open.send(true).unwrap(); }
            """,
        )
        findings = check_test_hygiene.find_dropped_watch_sends(root)
        assert findings == [
            ("crates/demo/src/lib.rs", 31, "interval"),
            ("crates/demo/src/lib.rs", 32, "shutdown"),
            ("crates/demo/src/lib.rs", 33, "renamed_stop"),
            ("crates/demo/src/lib.rs", 34, "typed_outcome"),
            ("crates/demo/src/lib.rs", 49, "gate"),
            ("crates/demo/src/lib.rs", 51, "dot0"),
            ("crates/demo/src/lib.rs", 53, "turbo"),
            ("crates/demo/tests/it/main.rs", 5, "open"),
        ], findings


def test_detects_raw_advisory_lock_literals_and_exempts_registry_and_comments() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/neha-sql/src/advisory_locks.rs",
            """
            pub const SCHEMA_INIT_LOCK: i64 = 734_220_001;
            pub const AUTH_RATE_LIMIT_LOCK: i32 = 734220100;
            """,
        )
        write(
            root,
            "crates/demo/src/lib.rs",
            """
            // Comments mentioning 734_220_008 or 734220008 are exempt.
            /// Doc comments mentioning 734_220_099 are also exempt.
            /* Block comments /* nested 734_220_005 */ 734220100 are exempt. */
            const BAD_CODE: i64 = 734_220_008;
            const BAD_COMPACT: i32 = 734220008;
            const BAD_SUFFIX: i32 = 734_220_002_i32;
            const BAD_SQL: &str = "SELECT pg_advisory_xact_lock(734_220_005)";
            const BAD_RAW_SQL: &str = r#"SELECT 1 FROM pg_locks WHERE classid = 734220100"#;
            """,
        )
        write(
            root,
            "crates/demo/tests/it/main.rs",
            """
            fn test_lock() {
                let _ = "DO $$ BEGIN PERFORM pg_advisory_xact_lock(734_220_004); END $$";
                let _ = 734220013i64;
            }
            """,
        )
        findings = check_test_hygiene.find_raw_advisory_lock_literals(root)
        assert findings == [
            ("crates/demo/src/lib.rs", 5, "734_220_008"),
            ("crates/demo/src/lib.rs", 6, "734220008"),
            ("crates/demo/src/lib.rs", 7, "734_220_002_i32"),
            ("crates/demo/src/lib.rs", 8, "734_220_005"),
            ("crates/demo/src/lib.rs", 9, "734220100"),
            ("crates/demo/tests/it/main.rs", 3, "734_220_004"),
            ("crates/demo/tests/it/main.rs", 4, "734220013i64"),
        ], findings

        problems = check_test_hygiene.run_checks(
            root, frozenset(), frozenset(), frozenset()
        )
        assert len(problems) == 7, problems
        assert all("advisory_locks.rs" in p for p in problems), problems


def test_detects_dev_dependency_postgres_and_sqlx_leaks() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/demo/Cargo.toml",
            """
            [package]
            name = "demo"
            version = "0.0.0"

            [features]
            postgres = ["sqlx/postgres"]

            [dependencies]
            sqlx = { version = "0.9", features = ["postgres"] }
            neha-host = { path = "../neha-host", features = ["postgres"] }

            [dev-dependencies]
            neha-gateway = { path = "../neha-gateway", features = ["postgres", "test-support"] }
            sqlx = { workspace = true, features = ["runtime-tokio", "sqlite"] }
            pg = { package = "sqlx", version = "0.9" }
            pg_sub = { package = "sqlx-sqlite", version = "0.9" }
            sqlx-core = { version = "0.9" }
            sqlx-postgres = { version = "0.9" }
            serde = { version = "1", features = ["derive"] }

            [dev-dependencies.extra]
            path = "../extra"
            features = ["postgres"]

            [target.'cfg(unix)'.dependencies]
            sqlx = { version = "0.9", features = ["postgres"] }

            [target.'cfg(unix)'.dev-dependencies]
            neha-host = { path = "../neha-host", features = ["postgres"] }
            """,
        )
        findings = check_test_hygiene.find_dev_dependency_leaks(root)
        assert findings == [
            ("crates/demo/Cargo.toml", "[dev-dependencies]", "extra", "postgres"),
            ("crates/demo/Cargo.toml", "[dev-dependencies]", "neha-gateway", "postgres"),
            ("crates/demo/Cargo.toml", "[dev-dependencies]", "pg", "sqlx"),
            ("crates/demo/Cargo.toml", "[dev-dependencies]", "pg_sub", "sqlx-sqlite"),
            ("crates/demo/Cargo.toml", "[dev-dependencies]", "sqlx", "sqlx"),
            ("crates/demo/Cargo.toml", "[dev-dependencies]", "sqlx-core", "sqlx-core"),
            (
                "crates/demo/Cargo.toml",
                "[dev-dependencies]",
                "sqlx-postgres",
                "sqlx-postgres",
            ),
            (
                "crates/demo/Cargo.toml",
                "[target.'cfg(unix)'.dev-dependencies]",
                "neha-host",
                "postgres",
            ),
        ], findings


def test_exempts_normal_and_non_postgres_dev_dependencies() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/demo/Cargo.toml",
            """
            [package]
            name = "demo"
            version = "0.0.0"

            [dependencies]
            sqlx = { version = "0.9", features = ["postgres"] }
            neha-host = { path = "../neha-host", features = ["postgres"] }

            [dev-dependencies]
            neha-gateway = { path = "../neha-gateway", features = ["test-support"] }
            serde = { version = "1", features = ["derive"] }

            [target.'cfg(unix)'.dependencies]
            sqlx = { version = "0.9", features = ["postgres"] }

            [target.'cfg(unix)'.dev-dependencies]
            x11rb = "0.13"
            """,
        )
        assert check_test_hygiene.find_dev_dependency_leaks(root) == []
        assert check_test_hygiene.check_dev_dependency_leaks(root, frozenset()) == []


def test_dev_sqlx_allowlist_matches_and_rejects_stale_entries() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/neha-app/Cargo.toml",
            """
            [package]
            name = "neha-app"
            version = "0.0.0"

            [dev-dependencies]
            sqlx = { workspace = true, features = ["runtime-tokio", "sqlite"] }
            """,
        )
        write(
            root,
            "crates/demo/Cargo.toml",
            """
            [package]
            name = "demo"
            version = "0.0.0"

            [dev-dependencies]
            sqlx = { workspace = true, features = ["sqlite"] }
            """,
        )
        allow = frozenset({("crates/neha-app/Cargo.toml", "sqlx")})
        problems = check_test_hygiene.check_dev_dependency_leaks(root, allow)
        assert len(problems) == 1, problems
        assert "crates/demo/Cargo.toml" in problems[0]

        stale = allow | {("crates/neha-app/Cargo.toml", "removed_sqlx")}
        problems = check_test_hygiene.check_dev_dependency_leaks(root, stale)
        joined = "\n".join(problems)
        assert len(problems) == 2, problems
        assert "stale DEV_DEP_SQLX_ALLOWLIST entry" in joined, joined
        assert "removed_sqlx" in joined, joined

        write(
            root,
            "crates/neha-app/Cargo.toml",
            """
            [package]
            name = "neha-app"
            version = "0.0.0"

            [dev-dependencies]
            sqlx = { workspace = true, features = ["runtime-tokio", "postgres"] }
            """,
        )
        problems = check_test_hygiene.check_dev_dependency_leaks(root, allow)
        joined = "\n".join(problems)
        assert "enables the `postgres` feature" in joined, joined
        assert len(problems) == 2, problems


def test_dev_sqlx_subcrates_are_never_allowlisted() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/neha-app/Cargo.toml",
            """
            [package]
            name = "neha-app"
            version = "0.0.0"

            [dev-dependencies]
            sqlx-postgres = "0.9"
            """,
        )
        allow = frozenset({("crates/neha-app/Cargo.toml", "sqlx-postgres")})
        problems = check_test_hygiene.check_dev_dependency_leaks(root, allow)
        joined = "\n".join(problems)
        assert len(problems) == 2, problems
        assert "directly depends on `sqlx-postgres`" in joined, joined
        assert "stale DEV_DEP_SQLX_ALLOWLIST entry" in joined, joined

        # A renamed key whose package is a sqlx-* subcrate is not exempt either,
        # even if its key matches an allowlisted `sqlx` key.
        write(
            root,
            "crates/neha-app/Cargo.toml",
            """
            [package]
            name = "neha-app"
            version = "0.0.0"

            [dev-dependencies]
            sqlx = { package = "sqlx-postgres", version = "0.9" }
            """,
        )
        allow = frozenset({("crates/neha-app/Cargo.toml", "sqlx")})
        problems = check_test_hygiene.check_dev_dependency_leaks(root, allow)
        joined = "\n".join(problems)
        assert len(problems) == 2, problems
        assert "directly depends on `sqlx-postgres`" in joined, joined
        assert "stale DEV_DEP_SQLX_ALLOWLIST entry" in joined, joined


def test_dev_dependency_guard_fails_closed_on_malformed_manifest() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(root, "crates/broken/Cargo.toml", "[dev-dependencies\n")
        findings = check_test_hygiene.find_dev_dependency_leaks(root)
        assert len(findings) == 1, findings
        rel, section, _error, kind = findings[0]
        assert (rel, section, kind) == (
            "crates/broken/Cargo.toml",
            "[manifest]",
            "manifest-error",
        ), findings
        problems = check_test_hygiene.check_dev_dependency_leaks(root, frozenset())
        assert len(problems) == 1, problems
        assert "crates/broken/Cargo.toml" in problems[0]
        assert "cannot read/parse Cargo.toml" in problems[0]


def test_run_checks_propagates_dev_dependency_allowlist_and_reports_stale() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write(
            root,
            "crates/neha-app/Cargo.toml",
            """
            [package]
            name = "neha-app"
            version = "0.0.0"

            [dev-dependencies]
            sqlx = { workspace = true, features = ["runtime-tokio", "sqlite"] }
            """,
        )
        write(
            root,
            "crates/neha-space/Cargo.toml",
            """
            [package]
            name = "neha-space"
            version = "0.0.0"

            [dev-dependencies]
            sqlx = { workspace = true, features = ["runtime-tokio", "sqlite"] }
            """,
        )
        assert check_test_hygiene.run_checks(root, frozenset(), frozenset()) == []

        write(
            root,
            "crates/demo/Cargo.toml",
            """
            [package]
            name = "demo"
            version = "0.0.0"

            [dev-dependencies]
            neha-gateway = { path = "../neha-gateway", features = ["postgres"] }
            sqlx-postgres = "0.9"
            """,
        )
        problems = check_test_hygiene.run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert len(problems) == 2, problems
        assert "crates/demo/Cargo.toml" in joined
        assert "enables the `postgres` feature" in joined
        assert "directly depends on `sqlx-postgres`" in joined
        (root / "crates/demo/Cargo.toml").unlink()

        # Deleting an allowlisted manifest must report its allowlist entry as stale.
        (root / "crates/neha-space/Cargo.toml").unlink()
        problems = check_test_hygiene.run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert len(problems) == 1, problems
        assert "stale DEV_DEP_SQLX_ALLOWLIST entry" in joined
        assert "crates/neha-space/Cargo.toml" in joined

        # Rewriting it without the dev-dependency must report the same stale entry.
        write(
            root,
            "crates/neha-space/Cargo.toml",
            """
            [package]
            name = "neha-space"
            version = "0.0.0"
            """,
        )
        problems = check_test_hygiene.run_checks(root, frozenset(), frozenset())
        joined = "\n".join(problems)
        assert len(problems) == 1, problems
        assert "stale DEV_DEP_SQLX_ALLOWLIST entry" in joined
        assert "crates/neha-space/Cargo.toml" in joined


def main() -> int:
    tests = (
        test_detects_unkeyed_mutable_test_statics,
        test_exempts_safe_statics_and_non_test_globals,
        test_detects_production_timing_durability_and_security_splits,
        test_exempts_benign_cfg_not_test_stubs_reexports_and_test_files,
        test_shrinking_allowlists_pass_matching_and_reject_stale_entries,
        test_detects_dropped_watch_sends_and_exempts_safe_uses,
        test_detects_raw_advisory_lock_literals_and_exempts_registry_and_comments,
        test_detects_dev_dependency_postgres_and_sqlx_leaks,
        test_exempts_normal_and_non_postgres_dev_dependencies,
        test_dev_sqlx_allowlist_matches_and_rejects_stale_entries,
        test_dev_sqlx_subcrates_are_never_allowlisted,
        test_dev_dependency_guard_fails_closed_on_malformed_manifest,
        test_run_checks_propagates_dev_dependency_allowlist_and_reports_stale,
        test_cli_entry_passes_on_clean_repo_and_fails_on_violation,
    )
    for test in tests:
        test()
    print(f"ok: {len(tests)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
