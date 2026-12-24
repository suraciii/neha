# Test architecture

## The gate

`just ci` is the single gate; the [Justfile](../Justfile) lists the recipes it runs.

Pull requests run `Preflight` (path classification with [ci_changes.py](../scripts/ci_changes.py), docs and Python checks, and conditional `zizmor`) followed by only the affected Linux domains in parallel (`Rust lint`, `Rust build & docs`, `UI checks`, `UI browser gate`, `Shells & deploy`, and `Tests`). Any unrecognized path or missing git history fails closed and triggers every domain. `Checks` is the required gate job aggregating every domain check job; `Tests` is the required Rust test suite and skips cleanly when Rust files are untouched. `Cluster chaos` runs on pull requests only when failover, schema rollout, hosting, gateway, or toolchain paths change (or when the `run-chaos` label is attached on open, push, or reopen), and on every Rust push to `main` or merge-queue group; it runs the ignored multi-process PostgreSQL suite (parallelizing all non-kill-round ignored cases at `--test-threads=3` before running `ten_process_kill_rounds` solo, with `NEHA_CHAOS_ROUNDS=3` on pull requests and `10` on `main`, merge-queue, and manual runs) and does not extend the default `just test` gate. `main` diffs against the last successful `main` CI commit so superseded queued pushes never drop code coverage. `Windows` and `MSRV` checks run in [cross-platform.yml](../.github/workflows/cross-platform.yml) on main, on every pull request, and on every merge-queue group, with the affected jobs selected by the same changed-path classifier; `macOS` runs there on a dedicated 6-hour schedule (skipping Windows and MSRV on the timer), on manual dispatches whenever `platform` is true, and on pull requests when the `run-macos` label is attached on open, push, or reopen, so scarce GitHub-hosted macOS arm64 runners do not time out during main merge bursts or block everyday pull requests. `Platform checks` is the required aggregate gate for those jobs: it passes only when `Preflight` succeeded and each platform job succeeded or was skipped by its own preflight output, so a failed or cancelled job always fails the gate and a failed upstream cannot let a selected job's skip pass. This workflow keeps its own concurrency group and last-green diffing on main so slow platform runners never stall `main`'s Linux checks or Cargo cache updates; pull-request runs cancel superseded runs, while main and merge-queue runs queue. Filtered platform unit suites use `cargo nextest run --no-tests=fail`. The macOS job combines its three package-filtered suites into one command and checks the same filterset with `cargo nextest list` so each package's group matches at least one test; a moved or renamed test therefore cannot pass silently with zero executed cases. The macOS x86_64 cross-link check runs in [nightly.yml](../.github/workflows/nightly.yml) instead, so a main push requests one macOS runner rather than two. A desktop-shell change also runs the Windows job for its Node suite, with the Rust steps conditional so a desktop-only merge does not rebuild them. Merge-queue groups run the affected Linux, Windows, and MSRV jobs. Main queues, and GitHub keeps only the newest pending run.

The classifier also emits `platform_runtime` to keep the required platform signal earlier than the Linux `Tests` job. A change to a service crate (`neha-space`, `neha-host`, `neha-gateway`, and the other backend crates) still runs the platform workspace compile and platform tests, but skips the headless frame probe in the macOS and Windows jobs; the full `cargo build --bin neha` and frame probe measured 267 s on macOS and 233 s on Windows in the run that introduced the split. The probe runs when a change touches the `neha` binary's runtime crates (`crates/neha`, `crates/neha-computer`, `crates/neha-sandbox`, `crates/neha-mcp`, `crates/neha-app`), the root Cargo manifests or toolchain (`Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/`), `eng/test_headless_watch.py`, or `eng/agent-desktop/`. When selected, the `cross-platform.yml` probe builds the lightweight `headless_screen_probe` example in `crates/neha-computer/examples/`, which accepts the same probe arguments and calls the same `LocalScreen` helpers without holding scarce macOS runners for four extra minutes during main merge bursts; [nightly.yml](../.github/workflows/nightly.yml) builds and links the full macOS (arm64 and x86_64) and Windows `neha` binaries. Unrecognized paths, full runs, and main pushes fail closed to true.

Workflow and Dependabot edits also run `zizmor` in `Preflight` to reject credential leaks, missing dependency cooldowns, and cache-poisoning regressions, and Stable releases in `release.yml` emit GitHub Artifact Attestations without reading mutable CI caches.

CI's throwaway `postgres:17-alpine` Docker containers in `Tests` and `Cluster chaos` mount `/var/lib/postgresql/data` on a 2 GiB `tmpfs` and launch with `max_connections=300`, `fsync=off`, `synchronous_commit=off`, `full_page_writes=off`, and `autovacuum=off` so ephemeral per-test schemas avoid container disk fsync latency and stay well below the connection ceiling. Local `just test-pg`, `just test-s3`, and `just test-bwrap` run through `cargo nextest run` with the same `max_connections=300` container flags and `NEHA_PG_MAX_CONNECTIONS=5` so per-test process isolation avoids `EMFILE` at the default file-descriptor limit.

`just test-chaos` builds the real N-1 `neha` binary from the revision in [`eng/chaos-baseline.lock`](chaos-baseline.lock), whose `SCHEMA_VERSION` is exactly one behind this checkout, fetching only that commit on shallow clones and keeping only the compiled executable in `target/chaos-old`. The lockfile is generated by `just chaos-baseline` after committing a schema bump: it refreshes `origin/main`, uses that tip when it has schema N-1, otherwise the bump commit's parent, and validates the result; commit its diff with the bump. The generator needs full git history, so run `git fetch --unshallow` in a shallow clone. `Preflight` validates the pin before the affected jobs run, and `eng/test-chaos.sh` refuses to run when the lockfile is not the N-1 schema baseline. `NEHA_TEST_OLD_REF` overrides the lockfile for one-off local experiments; `NEHA_TEST_OLD_BINARY` can point to an already built N-1 binary and skips the source check.

The workflow is ready for a merge queue, but GitHub offers merge queue for public repositories only when the repository is owned by an organization. This repository is user-owned, so the queue cannot be enabled until ownership moves.

CI uses GitHub-hosted runners by default. Set `CI_MAIN_SELF_HOSTED=true` to run the Linux `main` Rust jobs (`Rust lint`, `Rust build & docs`, and `Tests`) on a trusted runner labelled `neha-main`; that runner needs the workspace toolchain, Docker, bubblewrap, and the desktop test packages. Pull requests and merge-queue groups stay on hosted runners because a merge group contains unmerged pull-request code. Runner labels and event expressions are not an access boundary: a public pull request can edit the workflow to target a repository runner, so do not register a persistent self-hosted runner with this repository unless it is isolated and ephemeral (destroyed after each job).

`just test` runs the cases with nextest, which runs them concurrently across test binaries instead of one binary at a time, and runs `cargo test --doc` when any workspace crate contains a runnable Rust doc test. On a warm tree nextest measured 22-30s against 35-48s for `cargo test` over the same 3039 cases. [nextest.toml](../.config/nextest.toml) defines the `ci` profile selected by `NEXTEST_PROFILE=ci` in CI (`retries = 0`, 15s slow-test reporting, 120s hung-test termination, and JUnit output retained with verification evidence).

The Linux Tests job sets `NEXTEST_TEST_THREADS=8` and `NEHA_PG_MAX_CONNECTIONS=5` while [nextest.toml](../.config/nextest.toml) caps the heaviest Chromium (`hosted-browser`, 1 thread) and multi-node PostgreSQL (`postgres-heavy`, 6 threads) test groups so the shared PostgreSQL container (`max_connections=300`) stays safely below its connection limit and two cold Chromium stacks never compete on the 4-vCPU runner. The variables are set on the test step, not the job, because rust-cache includes job environment in its cache key. Local runs keep nextest's default, which follows the available parallelism.

`just test` gives each test thread an 8 MiB stack through `RUST_MIN_STACK`, the same headroom the `neha` and `neha-worker` binaries give their runtime threads. A debug build keeps every async frame whole, so a deep command chain can outgrow the 2 MiB a thread gets by default; the gate must measure the code, not that default.

Only `main` writes Cargo, pnpm, Playwright Chromium, SeaweedFS image, and N-1 chaos binary caches; pull-request and merge-group runs restore them read-only, `UI browser gate` shares the `pnpm-ui` store cache read-only instead of maintaining a duplicate store, and `Cache GC` prunes superseded generations on `refs/heads/main` after `Checks`, `Tests`, and `Cluster chaos` finish so total repository cache usage stays safely below the 10 GB eviction ceiling.

File-tool behavior uses the test-support file runtime, whose bubblewrap path does not exist: a file tool that wrongly starts a sandbox fails the test. Integration tests that construct a fenced runtime still require `NEHA_TEST_BWRAP=1` and a working bubblewrap installation.

`just verify` retains a gate run's evidence outside the repository; [Building and verification](../docs/building.md#evidence) states what it writes.

## Local display capture

The Linux Tests job installs Xvnc, xsetroot, openbox, and xterm on pull requests as well as main, so hosted desktop and screen-input tests run before merge. The capture test uses a private X server and verifies that the Local viewer can obtain a picture and detects a blank display.

## Browser client

A browser-client change is checked through the built client at 1440, 1080, 900, 390, and 320 CSS pixels in English and Chinese. A layout-changing interaction is also checked with reduced motion. Screenshots and recordings stay in the pull request; the repository keeps no visual evidence.

## Test quality

Tests must catch meaningful failures, not serve as formalities.

- Assert behavior through the interface a caller uses: return values, errors, state, and external effects.
- Derive the expected result from the specification, not from the implementation.
- A test must fail when the behavior breaks and pass when the implementation changes and the behavior does not.
- Test accepted and rejected boundaries, not incidental error wording.
- Keep tests deterministic: fixed seeds, no sleeps, no wall-clock or ordering assumptions.

## Cost

A test that takes minutes has no value: an assertion nobody runs protects nothing. Measure a test's cost before adding it, and delete a slow test rather than quarantining it.

A change that adds more than 30 seconds to `just ci` reports the measured cost in its pull request.

## Database-backed tests

`just ci` needs no database. A test that needs PostgreSQL reads
`NEHA_TEST_DATABASE_URL` and returns early without it, and `just test-pg` runs
those tests against a throwaway container that is removed when the run ends.

Most database behaviour is tested once, through the record contract: the same
assertions run against the SQLite and PostgreSQL fixtures, so an adapter that
drifts from the contract fails without a second test. A PostgreSQL-only test is
for what the contract cannot express — row-level security, advisory locks, the
query rewriter, a baseline upgrade — and it earns its place by covering a
statement the other backend does not run.

Test the database where it behaves like itself. An emulator or the other
backend's SQL diverges exactly where these tests are worth having: partial
indexes, `ON CONFLICT`, locked reads, and privileges.

One instance serves a run. Row-isolated Space tests share one pre-initialized `neha_test_space_shared_v<SCHEMA_VERSION>` schema (each test isolates its rows with a fresh random `space_id`), and row-isolated Host tests share `neha_test_host_shared_v<SCHEMA_VERSION>_<HOST_SCHEMA_VERSION>`. Shared schemas are initialized once under an advisory lock and reached through a per-connection `search_path`, never `ALTER DATABASE`; the first successful verification writes a cross-process stamp (`neha-test-pg-verified-*.stamp`) under `TMPDIR` so subsequent `nextest` test processes skip repeat catalog probes. Tests that mutate schema DDL, roles, versions, advisory-lock keys, deployment-global state, or fresh-deployment setup still make their own isolated schema and explicitly drop it with `drop_test_schema` at the end, so the catalog does not accumulate leaked schemas. Start from the same image tag CI uses so a failure is about the code, not the server.

A schema change adds a test that upgrades a database from the previous
baseline, not only one that creates it: a fresh database never proves that an
existing Space still starts.

## Placement

- Unit tests live in the module they test.
- Integration tests live in `tests/` and use the public interface. Each crate
  with integration tests has one binary, `tests/it/main.rs`, and its tests are
  modules of that binary: one hundred test files would otherwise be one
  hundred binaries to link.
- A crate whose integration tests need an internal fixture or field exposes it
  from a `test-support` feature-gated module (for example a runtime built by
  hand, or the write roots a fence test inspects). The integration target
  declares `required-features = ["test-support"]`, and the gate runs
  `cargo test --all-features`, so the tests run with the feature while a
  default build omits it.
- A doc test is for a public example that a reader will copy.

## Fixtures

Reuse a prepared fixture when another case in the same binary already prepared it for the same inputs. Build each fixture from the smallest deterministic input that exercises the behavior.

Scope every temporary file and directory created by a test to an owned `TempDir` / `t.after` cleanup (or reuse a static read-only fixture) instead of writing directly into `TMPDIR`. `just test` and `just desktop-check` isolate each run in a per-run `TMPDIR` and fail when tests leave stray temporary paths behind.

Do not weaken an assertion to keep a test fast. Delete the test instead, and record what it covered.
