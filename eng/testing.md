# Test architecture

Apply these rules to all new and modified tests; migrate legacy tests opportunistically when touching them, and promote recurring violations to deterministic enforcers per [AGENTS.md](../AGENTS.md#rule-to-enforcer).

## The gate

`just ci` is the single gate; the [Justfile](../Justfile) lists its recipes, and [ci.yml](../.github/workflows/ci.yml), [cross-platform.yml](../.github/workflows/cross-platform.yml), and [nextest.toml](../.config/nextest.toml) hold the runner, concurrency, and container settings.

- Pull requests classify changed paths with [ci_changes.py](../scripts/ci_changes.py) (unrecognized paths fail closed) and run the affected Linux, Windows, and MSRV jobs. `macOS` runs on schedule or with the `run-macos` label.
- The **Rust default features** job and `just ci` exercise the desktop configuration (no `postgres`, no `test-support`): workspace clippy (`just clippy-default-features`, part of `checks-rust-lint` locally and `Rust default features` in CI) plus the `neha-host`, `neha-deployment`, and `neha-app` unit tests (`just test-default-features`). A test that needs PostgreSQL or test-only features belongs behind those features, so the default-feature gate never depends on all-features-only coverage.
- `Cluster chaos` runs on failover, Record, schema rollout, hosting, gateway, or toolchain changes (or with `run-chaos`). It verifies the [pinned binary](chaos-baseline.lock) with the previous Space schema and that binary's actual Host schema (within the Host N-2 window). Run `just chaos-baseline` after committing a Space `SCHEMA_VERSION` bump; a Host-only bump does not move the pin.
- Only `main` writes CI caches, pull requests restore caches read-only, release builds never read mutable CI caches, and CI runs with `retries = 0`.
- Do not attach a persistent self-hosted runner to a public repository unless it is isolated and ephemeral; workflow edits in pull requests are untrusted input.
- `just verify` writes gate evidence outside the repository; see [Building and verification](../docs/building.md#evidence).

## Layering and boundaries

Test layering must follow distinct, necessary abstraction boundaries in the system. Never introduce shallow wrappers, pass-through traits, or fake layers just to move a test down a tier.

- Test every rule at the lowest real abstraction layer that owns it. Keep pure domain, policy, parsing, validation, and state-transition logic directly testable without starting higher layers.
- When a behavior lives in cross-boundary interaction (SQL semantics, IPC or wire framing, process isolation, routing, or shell lifecycle), test it at that real boundary instead of mocking the boundary away.
- When testing a local rule forces booting an entire server or application tree, check whether a genuine domain boundary is missing or entangled before adding test harness scaffolding.
- Express concurrency, lease, and settlement invariants in exhaustive formal models (`crates/neha-space/src/formal_models.rs`), and cover parser, path-fence, redaction, billing, and state-replay invariants with `proptest`.
- `just ci` needs no database. Put shared storage behavior in the SQLite and PostgreSQL contract suites so adapters cannot drift; keep PostgreSQL-only tests (gated by `NEHA_TEST_DATABASE_URL`, run with `just test-pg`) for semantics SQLite cannot run or where its SQL diverges (row-level security, advisory locks, locked reads, privileges, partial indexes, `ON CONFLICT`, and PostgreSQL baseline upgrades). Row-isolated PostgreSQL tests share the pre-initialized schema; tests that mutate schema DDL, roles, or global state create an isolated schema and drop it on exit. Every schema change must add an upgrade test from the previous baseline.

## Test quality and determinism

Tests must catch meaningful regressions, not serve as formalities.

- Assert behavior through the caller's interface (return values, errors, state, and external effects), derived from the specification rather than the implementation.
- Assert typed error variants, protocol status codes, or stable error codes. Do not assert incidental error wording unless a specification or caller contract depends on that text.
- Keep each test focused on one behavior or tightly coupled invariant. Do not bundle unrelated scenarios into one mega-test to amortize slow setup; exhaustive enum and wire-coverage tables are the deliberate exception.
- Do not weaken an assertion to keep a test fast. Delete the test instead, and record what it covered.

### Time and determinism

- Inject `Clock` (with `ManualClock` in tests) or use virtual time for domain and async timers, and fix seeds for randomized inputs.
- At real OS or network boundaries, pass timeouts and retry delays through explicit configuration structs (defaulting to production values) and synchronize with events, channels, or barriers.
- Never add `#[cfg(test)]` / `#[cfg(not(test))]` timing splits or `sleep`-to-synchronize races (`just check-test-hygiene` blocks new production test-cfg splits).

## Testability and test-support

- Prefer injecting time, timeouts, configuration, environment inputs, and narrow dependency ports at real boundaries over adding test-only hooks or self-forking test processes to pass environment variables.
- Do not add unkeyed process-global test `static` state. Scope any test hook or pause barrier to an instance or request identifier so tests remain safe even without per-test process isolation. For a one-shot async pause, use `neha_record::pause::PauseMap` on the owning instance when possible. Keep the guard until the operation reaches the pause; releasing or dropping it resumes the operation or cancels an unused pause.
- Do not fork production behavior or durability semantics with `#[cfg(test)]` or `#[cfg(not(test))]`; make timing or retry thresholds configurable instead.
- Keep `test-support` off in default builds (`required-features = ["test-support"]` on integration targets) and minimal: expose only the constructors, instance-scoped hooks, and protocol-level fakes cross-crate integration tests genuinely need.

## Placement and fixtures

- Keep short unit tests in the module they test; when a unit test block grows large enough to obscure production code, move it to a sibling test file (`#[cfg(test)] mod tests;`) so it keeps private access without adding a test binary.
- Put crate integration tests under one binary (`tests/it/main.rs`) and use doc tests only for public examples a reader will copy.
- Reuse small, protocol-owned fakes (in the crate that owns the protocol) and typed builders rather than copying mock servers or creating a cross-layer workspace test grab-bag that conflicts with [check_arch.py](../scripts/check_arch.py).
- Outside SQL storage and migration crates, do not mutate or assert internal tables with raw SQL; drive state through public boundaries or owned fixtures.
- Scope every temporary path to an owned `TempDir` or `t.after` cleanup (or reuse a static read-only fixture). `just test` and `just desktop-check` enforce a per-run `TMPDIR` zero-leak gate.

## Client and shell tests

- **Web UI**: test pure logic in plain modules or Solid `createRoot()`, page and widget behavior in its owning slice, and full `<App />` mounting only for cross-route shell wiring. New tests should use accessible semantic queries and realistic user events instead of CSS class selectors, avoid wrapping synchronous renders in `waitFor`, and reuse shared data builders and centrally reset browser environment stubs. Check built browser-client changes at 1440, 1080, 900, 390, and 320 CSS pixels in English and Chinese, plus reduced motion for layout-changing interactions; keep screenshots and recordings in the pull request, not the repository.
- **Desktop (Electron)**: export a dependency-injected shell factory from the main entrypoint (auto-starting only when executed directly) and keep pure policies in zero-dependency modules. Do not add `vm.runInContext` harnesses, global test bridges, module-loader patching, or global process monkey-patching.
- **Android**: keep business-logic tests as pure JVM unit tests without Android framework or network dependencies, and extract pure modules for WebView shell scripts.
- **Display and bubblewrap**: Linux `Tests` verifies Local display capture and blank-display detection against a private Xvnc server. File-tool tests use the test-support machine file runtime (no bubblewrap probe, so they run on any host); real bubblewrap fence tests run under `NEHA_TEST_BWRAP=1`.

## Cost

Use `just bench-live-commit` to compare live Record writes, not startup replay. Each of five fresh SQLite databases receives one Run with 100 action pairs and 100 steps. The benchmark reports total append time and per-commit p50 and p99. Compare the same workload on the same filesystem and report variation across samples. These numbers do not measure PostgreSQL or model calls.

A test that takes minutes has no value: an assertion nobody runs protects nothing. Measure a test's cost before adding it, and delete a slow test rather than quarantining it.

A change that adds more than 30 seconds to `just ci` reports the measured cost in its pull request.
