# Test architecture

## The gate

`just ci` is the single gate; the [Justfile](../Justfile) lists the recipes it runs.

Pull requests run `Preflight` (path classification with [ci_changes.py](../scripts/ci_changes.py), docs and Python checks, and conditional `zizmor`) followed by only the affected Linux domains in parallel (`Rust checks`, `UI checks`, `Shells & deploy`, and `Tests`). Any unrecognized path or missing git history fails closed and triggers every domain. `Checks` is the required gate job aggregating every domain check job; `Tests` is the required Rust test suite and skips cleanly when Rust files are untouched. `Cluster chaos` runs on pull requests only when failover, schema rollout, hosting, gateway, or toolchain paths change (or when the `run-chaos` label is attached on open, push, or reopen), and on every Rust push to `main` or merge-queue group; it runs the ignored multi-process PostgreSQL suite and does not extend the default `just test` gate. `main` diffs against the last successful `main` CI commit so superseded queued pushes never drop code coverage, skips platform jobs on docs-only merges, and runs macOS, Windows, MSRV, and real-desktop tests whenever platform or Rust code changed; the macOS x86_64 cross-link check runs in [nightly.yml](../.github/workflows/nightly.yml) instead, so a main push requests one macOS runner rather than two. A desktop-shell change also runs the Windows job for its Node suite, with the Rust steps conditional so a desktop-only merge does not rebuild them. Merge-queue groups run the affected Linux jobs and skip the platform jobs. Main queues, and GitHub keeps only the newest pending run.

Workflow and Dependabot edits also run `zizmor` in `Preflight` to reject credential leaks, missing dependency cooldowns, and cache-poisoning regressions, and Stable releases in `release.yml` emit GitHub Artifact Attestations without reading mutable CI caches.

CI's throwaway `postgres:17-alpine` service containers in `Tests` and `Cluster chaos` mount `/var/lib/postgresql/data` on a 2 GiB `tmpfs` so ephemeral per-test schemas avoid container disk fsync latency.

`just test-chaos` builds the real N-1 `neha` binary from a commit whose `SCHEMA_VERSION` is exactly one behind this checkout, fetching only that commit on shallow clones and keeping only the compiled executable in `target/chaos-old`. `NEHA_TEST_OLD_REF` selects that source revision; the script refuses to run when it is not the N-1 schema baseline. `NEHA_TEST_OLD_BINARY` can point to an already built N-1 binary and skips the source check.

The workflow is ready for a merge queue, but GitHub offers merge queue for public repositories only when the repository is owned by an organization. This repository is user-owned, so the queue cannot be enabled until ownership moves.

CI uses GitHub-hosted runners by default. Set `CI_MAIN_SELF_HOSTED=true` to run the two Linux `main` Rust jobs (`Rust checks` and `Tests`) on a trusted runner labelled `neha-main`; that runner needs the workspace toolchain, Docker, bubblewrap, and the desktop test packages. Pull requests and merge-queue groups stay on hosted runners because a merge group contains unmerged pull-request code. Runner labels and event expressions are not an access boundary: a public pull request can edit the workflow to target a repository runner, so do not register a persistent self-hosted runner with this repository unless it is isolated and ephemeral (destroyed after each job).

`just test` runs the cases with nextest, which runs them concurrently across test binaries instead of one binary at a time, and then runs the doc tests nextest does not support. On a warm tree nextest measured 22-30s against 35-48s for `cargo test` over the same 3039 cases. [nextest.toml](../.config/nextest.toml) defines the `ci` profile selected by `NEXTEST_PROFILE=ci` in CI (`retries = 0`, 15s slow-test reporting, 120s hung-test termination, and JUnit output retained with verification evidence).

The Linux Tests job sets `NEXTEST_TEST_THREADS=8`. The integration suites spend much of their time waiting on local servers, subprocesses, and S3, so more concurrent tests than cores pays off. The variable is set on the test step, not the job, because rust-cache includes job environment in its cache key. Local runs keep nextest's default, which follows the available parallelism.

Only `main` writes Cargo, pnpm, and N-1 chaos binary caches; pull-request and merge-group runs restore them read-only. This avoids pull-request-specific cache entries as concurrency rises and keeps total repository cache usage safely below the 10 GB eviction ceiling.

File-tool behavior uses the test-support file runtime, whose bubblewrap path does not exist: a file tool that wrongly starts a sandbox fails the test. Integration tests that construct a fenced runtime still require `NEHA_TEST_BWRAP=1` and a working bubblewrap installation.

`just verify` retains a gate run's evidence outside the repository; [Building and verification](../docs/building.md#evidence) states what it writes.

## Local display capture

The Linux Tests job installs Xvnc and xsetroot and checks both executables before running the capture test. The test uses a private X server and verifies that the Local viewer can obtain a picture and detects a blank display.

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

One instance serves a run. Each test makes its own isolated schema and acquires
schema-scoped initialization locks, so the suite runs concurrently under nextest
while sharing the `neha_runtime` role. Start from the same image tag CI uses so
a failure is about the code, not the server.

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

Do not weaken an assertion to keep a test fast. Delete the test instead, and record what it covered.
