set dotenv-load := false

# Show the available project commands when no recipe is supplied.
default:
    @just --list

# Check formatting without modifying files.
fmt:
    cargo fmt --all -- --check

# Lint the workspace; any warning fails. Clippy also type-checks every target.
clippy:
    cargo clippy --locked --workspace --all-targets --all-features -- -D warnings

# The Cluster Gateway binary path builds PostgreSQL without test-only hooks.
check-postgres-build:
    cargo check --locked -p neha-app --features postgres

# Run the workspace test suite. The integration binaries need the test-support
# feature for the internals their fixtures reach.
test:
    cargo nextest run --locked --workspace --all-features
    cargo test --locked --workspace --all-features --doc

# Run the real PostgreSQL multi-process failover and N/N-1 rollout suite.
# This is deliberately outside the default gate: ten lease-expiry rounds take
# several minutes. Set NEHA_TEST_DATABASE_URL to a disposable PostgreSQL 17 DB.
test-chaos:
    ./eng/test-chaos.sh

# Regenerate and validate the exact N-1 chaos baseline after a schema bump.
chaos-baseline:
    python3 eng/chaos_baseline.py update
    python3 eng/chaos_baseline.py check

# Check the N-1 generator's later-edit, stale-origin, and shallow cases.
check-chaos-baseline:
    PYTHONDONTWRITEBYTECODE=1 python3 eng/test_chaos_baseline.py -v

# Regenerate the client's wire types from the Rust definitions and fail when
# the committed files differ. The export runs in one process into a fresh
# directory, so the comparison also catches a removed type's stale file and a
# generated file nobody committed.
wire-types:
    @tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT; TS_RS_EXPORT_DIR="$tmp" cargo run --locked -q -p neha-wire --bin neha-wire; diff -ru ui/src/generated "$tmp"

# Run the Space and Control Plane tests with the S3 tests switched on; the environment comes from docs/storage.md.
test-s3:
    cargo test --locked -p neha-space --all-features
    cargo test --locked -p neha-host --all-features

# Run the tests that need a real PostgreSQL, against a throwaway container.
#
# The gate needs no database: these tests skip without NEHA_TEST_DATABASE_URL.
# One instance serves the run because every test makes its own isolated schema
# and acquires schema-scoped initialization locks.
test-pg:
    #!/usr/bin/env bash
    set -euo pipefail
    name="neha-test-pg-$$"
    port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')"
    cleanup() { docker rm -f "$name" >/dev/null 2>&1 || true; }
    trap cleanup EXIT
    docker run -d --name "$name" \
        --tmpfs /var/lib/postgresql/data:rw,size=2g \
        -e POSTGRES_USER=neha -e POSTGRES_PASSWORD=neha -e POSTGRES_DB=neha \
        -p "127.0.0.1:${port}:5432" postgres:17-alpine >/dev/null
    for _ in $(seq 1 60); do
        docker exec "$name" pg_isready -U neha -d neha >/dev/null 2>&1 && break
        sleep 1
    done
    docker exec "$name" pg_isready -U neha -d neha >/dev/null
    export NEHA_TEST_DATABASE_URL="postgres://neha:neha@127.0.0.1:${port}/neha"
    export NEHA_TEST_REQUIRE_POSTGRES=1
    # Run the whole library suite: a PostgreSQL-only case does not always have
    # "postgres" in its test name, and a name filter silently misses it.
    cargo test --locked -p neha-space --all-features --lib -- --test-threads=8
    cargo test --locked -p neha-space --all-features --test it -- --test-threads=8 postgres
    cargo test --locked -p neha-host --all-features --lib -- --test-threads=8
    cargo test --locked -p neha-host --all-features --test it -- --test-threads=8 postgres
    cargo test --locked -p neha-app --all-features --test it -- --test-threads=8 migrate_db
    cargo test --locked -p neha-app --all-features --test it -- --test-threads=8 gateway
    cargo test --locked -p neha-app --all-features --test it -- --test-threads=8 \
        cli::a_postgres_deployment_with_a_valid_kek_enforces_master_key_rls
    cargo test --locked -p neha-gateway --all-features

# Replay synthetic records of 10^5, 10^6, and 10^7 events and report time and
# memory. Not part of the gate: the largest record needs about 5 GB of disk.
bench-replay:
    cargo bench --locked -p neha-space --bench replay

# Run the machine-side tests with the fence switched on; needs bubblewrap (docs/building.md).
test-bwrap:
    cargo test --locked -p neha-computer --all-features

# Install the browser client's locked dependencies.
ui-deps:
    pnpm --dir ui install --frozen-lockfile

# Check and build the browser client.
ui-check: ui-deps
    pnpm --dir ui run check
    pnpm --dir ui run fsd
    pnpm --dir ui run build

# Install the desktop shell's locked dependencies.
desktop-deps:
    pnpm --dir apps/desktop install --frozen-lockfile

# Type-check the desktop shell's main process and run its unit checks.
desktop-check: desktop-deps
    pnpm --dir apps/desktop run check
    pnpm --dir apps/desktop test

# Fast Android shell lint for pull requests: syntax-check the web assets, compile
# the plain-Java address/list rules for Java 8, and parse JSON configuration.
# Needs Node and a JDK, but no Android SDK, Gradle, node_modules, or JUnit;
# nightly owns the Gradle unit tests and APK packaging.
android-lint:
    python3 scripts/check_android.py

# Validate Stable release versions and the Android update manifest contract.
check-android-release:
    python3 scripts/test_android_release.py

# Install the Android shell's locked dependencies.
android-deps:
    pnpm --dir apps/android install --frozen-lockfile

# Run the Android shell's unit tests.
android-check: android-deps
    pnpm --dir apps/android test

# Build the Android APK; a release APK is signed when NEHA_ANDROID_* names a keystore.
android-apk: android-deps
    pnpm --dir apps/android run apk:release

# Check licenses, advisories, duplicate versions, and registry sources.
deny:
    cargo deny --locked check

# Build the documentation; any rustdoc warning fails.
doc:
    RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps

# Reject Python bytecode and cache directories in the Git index.
check-python-cache:
    python3 scripts/check_python_cache.py

# Compile tracked Python sources in memory without creating bytecode caches.
check-python:
    python3 -c 'import pathlib, subprocess; paths = subprocess.check_output(["git", "ls-files", "-z", "--", "*.py"]).split(b"\0"); [compile(pathlib.Path(path.decode()).read_bytes(), path.decode(), "exec") for path in paths if path]'

# Reject broken links, heading defects, and presentation violations.
check-specs: check-specs-tests
    python3 scripts/check_specs.py --strict

check-specs-tests:
    python3 scripts/test_check_specs.py

# Verify the CI path classifier's domain rules and fail-closed defaults.
check-ci-changes:
    python3 scripts/test_ci_changes.py

# Documentation, Python, and CI classifier hygiene; needs no Rust, Node, or Java.
checks-docs: check-python-cache check-python check-specs check-ci-changes check-chaos-baseline

# Fast Rust formatting, dependency policy, and clippy lint checks.
checks-rust-lint: fmt deny clippy

# Rust feature-matrix build check, wire type drift check, and rustdoc check.
checks-rust-build: check-postgres-build wire-types doc

# Rust static checks; fail-fast formatting and policy checks run before compiles.
checks-rust: checks-rust-lint checks-rust-build

# Fast Android shell checks (web syntax, Java 8 rules, release version contract).
checks-android: android-lint check-android-release

# The gate's fast half; none of it starts the sandbox or the S3 store.
checks: checks-docs checks-rust ui-check desktop-check checks-android test-deploy

# Check the container and Cluster deployment manifests and scripts.
test-deploy:
    python3 -m unittest discover -s deploy/tests -v
    python3 deploy/k8s/tests/audit.py
    bash deploy/k8s/tests/smoke-safety.sh
    bash -n deploy/k8s/chaos.sh

# The full gate. Pull requests and main run the same recipes.
ci: checks test

# Run a gate recipe and retain source provenance, output, and exit status.
verify evidence_dir recipe='ci':
    python3 scripts/verify.py {{quote(evidence_dir)}} {{quote(recipe)}}
