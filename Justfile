set dotenv-load := false

# Show the available project commands when no recipe is supplied.
default:
    @just --list

# --- Local build and install ---

# Check local toolchain readiness (pass --json for machines or --strict for CI tools).
[group('install')]
doctor *args:
    @PYTHONDONTWRITEBYTECODE=1 python3 scripts/doctor.py {{args}}

# Build the `neha` binary and browser client (`ui/dist`) for local use.
[group('install')]
build profile='release-fast': ui-deps
    pnpm --dir ui run build
    cargo build --locked --profile {{quote(profile)}} -p neha-app --bin neha

# Build and install `neha` and its browser client to `prefix` (default: ~/.local).
[group('install')]
install prefix='~/.local' profile='release-fast':
    @PYTHONDONTWRITEBYTECODE=1 python3 scripts/install.py --prefix {{quote(prefix)}} --profile {{quote(profile)}}

# Remove the installed `neha` binary and browser client from `prefix` (keeps NEHA_HOME).
[group('install')]
uninstall prefix='~/.local':
    @PYTHONDONTWRITEBYTECODE=1 python3 scripts/install.py --prefix {{quote(prefix)}} --uninstall

# --- Agent and inner-loop helpers ---

# Run only the gate recipes affected by local branch and working-tree changes.
[group('dev')]
ci-changed *args:
    @PYTHONDONTWRITEBYTECODE=1 python3 scripts/ci_changed.py {{args}}

# Auto-format Rust and client sources (browser UI, desktop shell, and Android shell).
[group('dev')]
fix: ui-deps desktop-deps android-deps
    cargo fmt --all
    pnpm --dir ui exec biome check --write .
    pnpm --dir apps/desktop exec biome check --write .
    pnpm --dir apps/android exec biome check --write .

# Regenerate committed TypeScript wire types, cross-stack endpoint paths, and
# desktop preload channels.
[group('dev')]
codegen:
    @tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT; mkdir -p "$tmp/ui"; NEHA_WIRE_ROOT="$tmp" TS_RS_EXPORT_DIR="$tmp/ui" cargo run --locked -q -p neha-wire --bin neha-wire && rm -rf ui/src/generated && cp -R "$tmp/ui" ui/src/generated && cp "$tmp/apps/desktop/src/generated/endpoints.js" apps/desktop/src/generated/endpoints.js && cp "$tmp/apps/android/android/app/src/main/java/ai/neha/android/Endpoints.java" apps/android/android/app/src/main/java/ai/neha/android/Endpoints.java
    pnpm --dir apps/desktop run channels

# Build `neha` and the browser client, then run the server-only end-to-end smoke gate.
[group('dev')]
smoke profile='release-fast': (build profile)
    #!/usr/bin/env bash
    set -euo pipefail
    dir={{quote(profile)}}
    [ "$dir" = "dev" ] && dir="debug"
    bin="${CARGO_TARGET_DIR:-target}/${dir}/neha"
    NEHA_SMOKE_BINARY="$bin" NEHA_SMOKE_UI="ui/dist" node scripts/e2e/smoke.mjs --server-only

# Build `neha` and the browser client, then run the Playwright browser smoke gate.
[group('dev')]
smoke-browser profile='release-fast': (build profile)
    #!/usr/bin/env bash
    set -euo pipefail
    dir={{quote(profile)}}
    [ "$dir" = "dev" ] && dir="debug"
    bin="${CARGO_TARGET_DIR:-target}/${dir}/neha"
    pnpm --dir scripts/e2e install --frozen-lockfile
    NEHA_SMOKE_BINARY="$bin" NEHA_SMOKE_UI="ui/dist" node scripts/e2e/smoke.mjs

# Check local release readiness (pass --online to verify GitHub secrets and CI).
[group('release')]
release-check *args:
    @PYTHONDONTWRITEBYTECODE=1 python3 scripts/release_prep.py check {{args}}

# Bump Cargo.toml + apps/android/package.json and cut changelogs for a release.
[group('release')]
release-cut version *args:
    @PYTHONDONTWRITEBYTECODE=1 python3 scripts/release_prep.py cut {{quote(version)}} {{args}}

# Render the bilingual GitHub Release notes for a version from CHANGELOG files.
[group('release')]
release-notes version *args:
    @PYTHONDONTWRITEBYTECODE=1 python3 scripts/release_prep.py render-notes {{quote(version)}} {{args}}

# Download non-release Nightly/CI installers or binaries from GitHub Actions Artifacts.
[group('release')]
nightly-download platform='linux' *args:
    @PYTHONDONTWRITEBYTECODE=1 python3 scripts/download_nightly.py --platform {{quote(platform)}} {{args}}

# --- Static and domain checks ---

# Check formatting without modifying files.
[group('check')]
fmt:
    cargo fmt --all -- --check

# Lint the workspace; any warning fails. Clippy also type-checks every target.
[group('check')]
clippy:
    cargo clippy --locked --workspace --all-targets --all-features -- -D warnings

# The Cluster Gateway binary path builds PostgreSQL without test-only hooks.
[group('check')]
check-postgres-build:
    cargo clippy --locked -p neha-app --features postgres -- -D warnings

# Lint the workspace with default features: the desktop release configuration
# (no `postgres`, no `test-support`). `clippy` proves the all-features matrix;
# this proves the shipped configuration compiles without warnings.
[group('check')]
clippy-default-features:
    @tree="$(cargo tree --locked -p neha-app --edges normal --prefix none)" || exit 1; \
        if printf '%s\n' "$tree" | grep -q '^sqlx-postgres '; then \
            echo 'The default desktop build must not link sqlx-postgres.' >&2; exit 1; \
        fi
    cargo clippy --locked --workspace -- -D warnings

# Regenerate the client's wire types and cross-stack endpoint paths from the
# Rust definitions and fail when the committed files differ. The export runs
# in one process into a fresh directory, so the comparison also catches a
# removed type's stale file and a generated file nobody committed.
[group('check')]
wire-types:
    @tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT; mkdir -p "$tmp/ui"; NEHA_WIRE_ROOT="$tmp" TS_RS_EXPORT_DIR="$tmp/ui" cargo run --locked -q -p neha-wire --bin neha-wire && diff -ru ui/src/generated "$tmp/ui" && diff -u apps/desktop/src/generated/endpoints.js "$tmp/apps/desktop/src/generated/endpoints.js" && diff -u apps/android/android/app/src/main/java/ai/neha/android/Endpoints.java "$tmp/apps/android/android/app/src/main/java/ai/neha/android/Endpoints.java"

# Install the browser client's locked dependencies.
[group('check')]
ui-deps:
    pnpm --dir ui install --frozen-lockfile

# Check and build the browser client.
# Biome, TypeScript, Steiger, and the production Vite build read `ui/src`
# independently (`dist` is ignored by all three linters), so they overlap
# cleanly before Vitest saturates all cores.
[group('check')]
ui-check: ui-deps
    #!/usr/bin/env bash
    set -euo pipefail
    tmp="$(mktemp -d)"
    pids=()
    cleanup() {
        local pid
        for pid in ${pids[@]+"${pids[@]}"}; do
            kill "$pid" 2>/dev/null || true
        done
        rm -rf "$tmp"
    }
    trap cleanup EXIT INT TERM
    names=(biome tsc fsd build)
    pnpm --dir ui exec biome check . >"$tmp/biome.log" 2>&1 &
    pids+=($!)
    pnpm --dir ui exec tsc --noEmit >"$tmp/tsc.log" 2>&1 &
    pids+=($!)
    pnpm --dir ui run fsd >"$tmp/fsd.log" 2>&1 &
    pids+=($!)
    pnpm --dir ui run build >"$tmp/build.log" 2>&1 &
    pids+=($!)
    failed=0
    for i in "${!names[@]}"; do
        name="${names[$i]}"
        if ! wait "${pids[$i]}"; then
            printf 'ui-check: %s failed:\n' "$name" >&2
            cat "$tmp/$name.log" >&2
            failed=1
        fi
    done
    if [ "$failed" -ne 0 ]; then
        exit 1
    fi
    pnpm --dir ui exec vitest run

# Install the browser gate's locked dependencies alongside the UI dependencies.
[group('check')]
ui-browser-deps: ui-deps
    pnpm --dir scripts/e2e install --frozen-lockfile

# Install the browser gate's locked dependencies and run its deterministic
# real-Chromium Board lanes and UI geometry gates against one shared Vite build.
# Kept out of `ui-check` / `ci` so a local default gate does not require a
# Playwright browser download.
[group('check')]
ui-browser-check: ui-browser-deps
    #!/usr/bin/env bash
    set -euo pipefail
    base="${TMPDIR:-/tmp}"
    dist="$(mktemp -d "${base%/}/neha-browser-gate-dist.XXXXXX")"
    trap 'rm -rf "$dist"' EXIT
    NEHA_BROWSER_GATE_DIST="$dist" pnpm --dir ui exec vite build --config vite.browser.config.ts
    NEHA_BROWSER_GATE_PREBUILT_DIST="$dist" node scripts/e2e/board-lanes.mjs
    NEHA_BROWSER_GATE_PREBUILT_DIST="$dist" node scripts/e2e/ui-geometry.mjs

# Install the desktop shell's locked dependencies.
[group('check')]
desktop-deps:
    pnpm --dir apps/desktop install --frozen-lockfile

# Lint, type-check, and generate-check the desktop shell and run its unit
# checks inside a per-run TMPDIR, failing when any test leaves temporary files
# behind.
[group('check')]
desktop-check: desktop-deps
    #!/usr/bin/env bash
    set -euo pipefail
    pnpm --dir apps/desktop run check
    base="${TMPDIR:-/tmp}"
    tmp="$(mktemp -d "${base%/}/neha-desktop-test.XXXXXX")"
    trap 'rm -rf "$tmp"' EXIT
    TMPDIR="$tmp" pnpm --dir apps/desktop test
    leaked="$(find "$tmp" -mindepth 1 -maxdepth 1 ! -name 'node-compile-cache' -print)"
    if [ -n "$leaked" ]; then
        printf 'desktop tests leaked temporary paths:\n%s\n' "$leaked" >&2
        exit 1
    fi

# Fast Android shell lint for pull requests: syntax-check the web assets, run
# every plain-Java unit suite through the JUnit shim for Java 8, and parse JSON
# configuration. Needs Node and a JDK, but no Android SDK, Gradle, node_modules,
# or JUnit; the path-gated Gradle job and nightly own Gradle and APK builds.
[group('check')]
android-lint:
    python3 scripts/check_android.py

# Validate Stable release versions and the Android update manifest contract.
[group('check')]
check-android-release:
    python3 scripts/test_android_release.py

# Regenerate the Android UniFFI Kotlin bindings from `neha-p2p-ffi` into a
# temporary directory and fail when either committed copy differs.
[group('check')]
check-android-ffi-bindings:
    #!/usr/bin/env bash
    set -euo pipefail
    target_dir="${CARGO_TARGET_DIR:-target}"
    cargo build --locked -p neha-p2p-ffi --features bindgen
    case "$(uname -s)" in
      Darwin) lib="${target_dir}/debug/libneha_p2p_ffi.dylib" ;;
      MINGW*|MSYS*|CYGWIN*) lib="${target_dir}/debug/neha_p2p_ffi.dll" ;;
      *) lib="${target_dir}/debug/libneha_p2p_ffi.so" ;;
    esac
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    cargo run --locked -p neha-p2p-ffi --features bindgen --bin uniffi-bindgen -- \
      generate \
      "$lib" \
      --language kotlin \
      --no-format \
      --out-dir "$tmp"
    generated="$tmp/ai/neha/android/p2p/neha_p2p_ffi.kt"
    diff -u crates/neha-p2p-ffi/android/kotlin/ai/neha/android/p2p/neha_p2p_ffi.kt "$generated"
    diff -u apps/android/android/app/src/main/java/ai/neha/android/p2p/neha_p2p_ffi.kt "$generated"

# Install the Android shell's locked dependencies.
[group('check')]
android-deps:
    pnpm --dir apps/android install --frozen-lockfile

# Build the Android P2P FFI for the two shipped ABIs and place the stripped
# libraries in the app's jniLibs source set. The release APK depends on this,
# while android-check runs only the shell's JS and Gradle JVM checks locally so
# it does not require an NDK; CI's Android Gradle job also clippy-checks
# neha-p2p-ffi for aarch64-linux-android.
[group('test')]
android-ffi:
    #!/usr/bin/env bash
    set -euo pipefail
    : "${ANDROID_HOME:?export ANDROID_HOME to the Android SDK directory}"
    export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/28.2.13676358}"
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
    cargo ndk \
      --target arm64-v8a --target x86_64 \
      --platform 26 \
      build --locked --profile android-ffi --lib -p neha-p2p-ffi
    jni_libs="apps/android/android/app/src/main/jniLibs"
    mkdir -p "$jni_libs/arm64-v8a" "$jni_libs/x86_64"
    cp "$CARGO_TARGET_DIR/aarch64-linux-android/android-ffi/libneha_p2p_ffi.so" \
      "$jni_libs/arm64-v8a/libneha_p2p_ffi.so"
    cp "$CARGO_TARGET_DIR/x86_64-linux-android/android-ffi/libneha_p2p_ffi.so" \
      "$jni_libs/x86_64/libneha_p2p_ffi.so"
    arm64="$jni_libs/arm64-v8a/libneha_p2p_ffi.so"
    x86_64="$jni_libs/x86_64/libneha_p2p_ffi.so"
    arm64_bytes="$(wc -c < "$arm64")"
    x86_64_bytes="$(wc -c < "$x86_64")"
    if [ "$arm64_bytes" -gt $((10 * 1000 * 1000)) ]; then
      printf 'arm64 FFI library is too large: %s bytes (budget 10000000)\n' "$arm64_bytes" >&2
      exit 1
    fi
    printf 'libneha_p2p_ffi.so: arm64-v8a=%s bytes, x86_64=%s bytes\n' "$arm64_bytes" "$x86_64_bytes"

# Check and test the Android shell: Biome for the chooser and its tests, then
# the chooser tests and the Gradle JVM unit tests.
[group('check')]
android-check: android-deps
    pnpm --dir apps/android run check
    pnpm --dir apps/android test

# Check licenses, advisories, duplicate versions, and registry sources.
[group('check')]
deny:
    cargo deny --locked check

# Build the documentation; any rustdoc warning fails.
[group('check')]
doc:
    RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps

# Reject Python bytecode and cache directories in the Git index.
[group('check')]
check-python-cache:
    python3 scripts/check_python_cache.py

# Reject Windows-ambiguous tracked paths: device names and module case collisions.
[group('check')]
check-windows-paths: check-windows-paths-tests
    python3 scripts/check_windows_paths.py

[group('check')]
check-windows-paths-tests:
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_check_windows_paths.py

# Compile tracked Python sources in memory without creating bytecode caches.
[group('check')]
check-python:
    python3 -c 'import pathlib, subprocess; paths = subprocess.check_output(["git", "ls-files", "-z", "--", "*.py"]).split(b"\0"); [compile(pathlib.Path(path.decode()).read_bytes(), path.decode(), "exec") for path in paths if path]'

# Enforce Rust workspace 3-layer boundaries and neha-space 3-tier layering.
[group('check')]
check-arch: check-arch-tests
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/check_arch.py

# Verify transitive Cargo dependency purity with `cargo metadata` (no Rust compile).
[group('check')]
check-arch-metadata:
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/check_arch.py --with-metadata

[group('check')]
check-arch-tests:
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_check_arch.py

# Enforce Rust test-hygiene and watch-channel invariants: no new unkeyed
# mutable global test statics, production test-cfg timing/durability/security
# splits, `.send(...)` on dropped-receiver `watch::channel` senders, raw
# advisory lock literals, or PostgreSQL/SQLx `[dev-dependencies]`.
[group('check')]
check-test-hygiene: check-test-hygiene-tests
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/check_test_hygiene.py

[group('check')]
check-test-hygiene-tests:
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_check_test_hygiene.py

# Reject broken links, heading defects, and presentation violations.
[group('check')]
check-specs: check-specs-tests
    python3 scripts/check_specs.py --strict

[group('check')]
check-specs-tests:
    python3 scripts/test_check_specs.py

# Verify the CI path classifier's domain rules and fail-closed defaults.
[group('check')]
check-ci-changes:
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_ci_changes.py

# Verify local build, install, doctor, and incremental CI helpers.
[group('check')]
check-local-dx:
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_local_dx.py

# Verify release preflight, version-cut, CDN distribution, and nightly download helpers.
[group('check')]
check-release-prep:
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_release_prep.py -v
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_distribute_cdn.py -v
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_download_nightly.py -v

# Verify shared draft release asset/manifest/notes contract checks.
[group('check')]
check-verify-release-draft:
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_verify_release_draft.py -v

# Check the N-1 generator's later-edit, stale-origin, and shallow cases, and
# verify the checked-in baseline matches the current schema.
[group('check')]
check-chaos-baseline:
    PYTHONDONTWRITEBYTECODE=1 python3 eng/test_chaos_baseline.py -v
    PYTHONDONTWRITEBYTECODE=1 python3 eng/chaos_baseline.py check --no-fetch

# Documentation, Python, architecture, and CI classifier hygiene; needs no Rust, Node, or Java.
[group('check')]
checks-docs: check-python-cache check-windows-paths check-python check-arch check-test-hygiene check-specs check-ci-changes check-local-dx check-release-prep check-verify-release-draft check-chaos-baseline

# All-features Rust formatting, architecture boundaries, dependency policy, and
# clippy checks (used by CI's `Rust lint` job while `Rust default features`
# runs `clippy-default-features` alongside its unit tests).
# `check-arch-metadata` runs every `check-arch` rule plus `--with-metadata`; `Preflight`
# already runs `check-arch-tests` + `check-arch` + `check-test-hygiene`.
[group('check')]
checks-rust-lint-all-features: fmt check-arch-metadata check-test-hygiene deny clippy

# Fast Rust formatting, architecture boundaries, dependency policy, and clippy
# lint checks under both the all-features matrix and the default-feature
# desktop release configuration.
[group('check')]
checks-rust-lint: checks-rust-lint-all-features clippy-default-features

# Default-feature desktop release clippy and unit tests (used by CI's
# `Rust default features` job).
[group('check')]
checks-rust-default-features: clippy-default-features test-default-features

# Rust feature-matrix build check, wire type drift check, and rustdoc check.
[group('check')]
checks-rust-build: check-postgres-build wire-types doc

# Rust static checks; fail-fast formatting and policy checks run before compiles.
[group('check')]
checks-rust: checks-rust-lint checks-rust-build

# Fast Android shell checks (web syntax, Java 8 rules, release version contract).
[group('check')]
checks-android: android-lint check-android-release

# Check the container and Cluster deployment manifests and scripts.
[group('check')]
test-deploy:
    python3 -m unittest discover -s deploy/tests -v
    python3 deploy/k8s/tests/audit.py
    bash deploy/k8s/tests/smoke-safety.sh
    bash -n deploy/k8s/chaos.sh

# The gate's fast half; none of it starts the sandbox or the S3 store.
[group('check')]
checks: checks-docs checks-rust ui-check desktop-check checks-android test-deploy

# --- Test suites, benchmarks, and packaging ---

# Run the workspace test suite. The integration binaries need the test-support
# feature for the internals their fixtures reach.
# RUST_MIN_STACK matches the 8 MiB the `neha` and `neha-worker` binaries give
# their runtime threads: a debug-build async chain reaches deeper than the
# 2 MiB a test thread gets by default, and the gate must not fail on that.
# Running inside a per-run TMPDIR keeps stray files off the host `/tmp` on
# interruption and fails the gate when any test leaks temporary paths (other
# than the shared SQLite schema template cache and PostgreSQL verification
# stamps). A separate per-run
# XDG_CONFIG_HOME and NEHA_CREDENTIAL keep tests from ever touching the
# developer's `~/.config/neha/credential.json` or `~/.config/neha/spaces/`.
[group('test')]
test:
    #!/usr/bin/env bash
    set -euo pipefail
    base="${TMPDIR:-/tmp}"
    tmp="$(mktemp -d "${base%/}/neha-test.XXXXXX")"
    xdg="$(mktemp -d "${base%/}/neha-test-xdg.XXXXXX")"
    trap 'rm -rf "$tmp" "$xdg"' EXIT
    export TMPDIR="$tmp"
    export XDG_CONFIG_HOME="$xdg"
    export NEHA_CREDENTIAL="$xdg/neha/credential.json"
    export RUST_MIN_STACK=8388608
    cargo nextest run --locked --workspace --all-features
    # Only pay the rustdoc --test pass across library crates when at least one
    # runnable Rust doc test may exist (skips binary-only crates/main.rs,
    # ignores doc-like tokens inside string literals, and stays fail-closed on
    # real block/attr/fenced/indented doc tests).
    if python3 - <<'PY'; then
    import pathlib, re, sys
    SKIP = {"text","plain","json","toml","yaml","yml","sh","bash","zsh","sql","console","ignore","mermaid","html","css","js","ts","tsx","markdown","md","diff","xml","http","ini","dockerfile"}
    QUICK = re.compile(r'```|~~~|/\*[*!]|#!?\[\s*(?:doc\s*=|cfg_attr\b[^\]]*\bdoc\s*=)|//[/!](?: {5,}|\t)\S')
    TOK = re.compile(r'(?<![A-Za-z0-9_])[bc]?r(#*)"|"(?:\\(?:\r\n|[\s\S])|[^"\\])*"|\'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^\'\\\n])\'|//[^\n]*|/\*|#!?\[\s*(?:doc\s*=|cfg_attr\b[^\]]*\bdoc\s*=)')
    FENCE = re.compile(r'^\s*(?:[>\-\*]\s*)*(`{3,}|~{3,})(.*)$')
    ATTR_DOC_CODE = re.compile(r'```|~~~|include_str!|(?:^|[\n\\]n|")(?: {4,}|\t)\S', re.MULTILINE)
    INDENTED = re.compile(r'^(?: {5,}|\t)\S')
    def has_doctest(text):
        if not QUICK.search(text):
            return False
        pos, n, in_fence, last_doc_end = 0, len(text), None, -1
        while pos < n:
            m = TOK.search(text, pos)
            if not m:
                return False
            tok = m.group(0)
            if tok.endswith('"') and tok[0] in 'bcr':
                end = text.find('"' + m.group(1), m.end())
                if end < 0:
                    return True
                pos = end + 1 + len(m.group(1))
            elif tok[0] in '"\'':
                pos = m.end()
            elif tok.startswith('//'):
                pos = m.end()
                if not ((tok.startswith('///') and not tok.startswith('////')) or tok.startswith('//!')):
                    continue
                gap = text[last_doc_end:m.start()] if last_doc_end >= 0 else None
                if gap is None or gap.count('\n') != 1 or gap.strip():
                    in_fence = None
                last_doc_end = pos
                body = tok[3:]
                fm = FENCE.match(body)
                if fm:
                    marker, info = fm.group(1), fm.group(2)
                    if in_fence is not None:
                        if marker[0] == in_fence[0] and len(marker) >= len(in_fence) and not info.strip():
                            in_fence = None
                    else:
                        in_fence = marker
                        tags = {t.strip().lower() for t in info.replace(',', ' ').split() if t.strip()}
                        if not (tags & SKIP):
                            return True
                elif in_fence is None and INDENTED.match(body):
                    return True
            elif tok == '/*':
                start = m.start()
                if (text.startswith('/**', start) and not text.startswith('/***', start) and not text.startswith('/**/', start)) or text.startswith('/*!', start):
                    return True
                depth, i = 1, m.end()
                while i < n and depth > 0:
                    if text.startswith('/*', i): depth += 1; i += 2
                    elif text.startswith('*/', i): depth -= 1; i += 2
                    else: i += 1
                pos = i
            else:
                depth, i = 1, m.end()
                while i < n and depth > 0:
                    c = text[i]
                    if c == '"':
                        i += 1
                        while i < n and text[i] != '"':
                            i += 2 if text[i] == '\\' else 1
                        i += 1
                    elif c in 'bcr' and (i == 0 or not (text[i-1].isalnum() or text[i-1] == '_')):
                        rm = re.match(r'[bc]?r(#*)"', text[i:])
                        if rm:
                            end = text.find('"' + rm.group(1), i + rm.end())
                            if end < 0:
                                return True
                            i = end + 1 + len(rm.group(1))
                        else:
                            i += 1
                    elif c == '[': depth += 1; i += 1
                    elif c == ']': depth -= 1; i += 1
                    else: i += 1
                if ATTR_DOC_CODE.search(text[m.end():i]):
                    return True
                pos = i
        return False
    for crate in pathlib.Path("crates").iterdir():
        src = crate / "src"
        if not (src / "lib.rs").is_file():
            continue
        for p in src.rglob("*.rs"):
            rel = p.relative_to(src)
            if rel == pathlib.Path("main.rs") or (rel.parts and rel.parts[0] == "bin"):
                continue
            if has_doctest(p.read_text(encoding="utf-8", errors="ignore")):
                sys.exit(0)
    sys.exit(1)
    PY
        cargo test --locked --workspace --all-features --doc
    fi
    leaked="$(find "$tmp" -mindepth 1 -maxdepth 1 ! -name 'neha-test-sqlite-template-*.sqlite3' ! -name 'neha-test-pg-verified-*.stamp' -print)"
    if [ -n "$leaked" ]; then
        printf 'workspace tests leaked temporary paths:\n%s\n' "$leaked" >&2
        find "$tmp" -mindepth 2 -maxdepth 3 -print >&2
        exit 1
    fi

# Run the Host, Deployment, and App test suites with default features: the
# desktop release configuration (no `postgres`, no `test-support`). Their
# integration binaries declare `required-features = ["test-support"]`, so this
# is the lib unit suites; `test` runs the full all-features workspace suite.
# Same isolation and temporary-path leak gate as `test`.
[group('test')]
test-default-features:
    #!/usr/bin/env bash
    set -euo pipefail
    base="${TMPDIR:-/tmp}"
    tmp="$(mktemp -d "${base%/}/neha-test-default-features.XXXXXX")"
    xdg="$(mktemp -d "${base%/}/neha-test-xdg.XXXXXX")"
    trap 'rm -rf "$tmp" "$xdg"' EXIT
    export TMPDIR="$tmp"
    export XDG_CONFIG_HOME="$xdg"
    export NEHA_CREDENTIAL="$xdg/neha/credential.json"
    export RUST_MIN_STACK=8388608
    cargo nextest run --locked -p neha-host -p neha-deployment -p neha-app
    leaked="$(find "$tmp" -mindepth 1 -maxdepth 1 ! -name 'neha-test-sqlite-template-*.sqlite3' ! -name 'neha-test-pg-verified-*.stamp' -print)"
    if [ -n "$leaked" ]; then
        printf 'default-feature tests leaked temporary paths:\n%s\n' "$leaked" >&2
        find "$tmp" -mindepth 2 -maxdepth 3 -print >&2
        exit 1
    fi

# Run the real PostgreSQL multi-process failover and N/N-1 rollout suite.
# This is deliberately outside the default gate: ten lease-expiry rounds take
# several minutes. Set NEHA_TEST_DATABASE_URL to a disposable PostgreSQL 17 DB.
[group('test')]
test-chaos:
    ./eng/test-chaos.sh

# Regenerate and validate the exact N-1 chaos baseline after a schema bump.
[group('test')]
chaos-baseline:
    python3 eng/chaos_baseline.py update
    python3 eng/chaos_baseline.py check

# Run the Space and Control Plane tests with the S3 tests switched on; the environment comes from docs/storage.md.
[group('test')]
test-s3:
    #!/usr/bin/env bash
    set -euo pipefail
    base="${TMPDIR:-/tmp}"
    xdg="$(mktemp -d "${base%/}/neha-test-xdg.XXXXXX")"
    trap 'rm -rf "$xdg"' EXIT
    export XDG_CONFIG_HOME="$xdg"
    export NEHA_CREDENTIAL="$xdg/neha/credential.json"
    cargo nextest run --locked \
        -p neha-blob -p neha-space -p neha-host -p neha-deployment \
        --all-features --no-fail-fast

# Run the tests that need a real PostgreSQL, against a throwaway container.
#
# The gate needs no database: these tests skip without NEHA_TEST_DATABASE_URL.
# One instance serves the run because every test makes its own isolated schema
# and acquires schema-scoped initialization locks.
[group('test')]
test-pg:
    #!/usr/bin/env bash
    set -euo pipefail
    base="${TMPDIR:-/tmp}"
    tmp="$(mktemp -d "${base%/}/neha-test-pg-tmp.XXXXXX")"
    xdg="$(mktemp -d "${base%/}/neha-test-xdg.XXXXXX")"
    name="neha-test-pg-$$"
    port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')"
    cleanup() { docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$tmp" "$xdg"; }
    trap cleanup EXIT INT TERM
    export TMPDIR="$tmp"
    export XDG_CONFIG_HOME="$xdg"
    export NEHA_CREDENTIAL="$xdg/neha/credential.json"
    docker run -d --name "$name" \
        --tmpfs /var/lib/postgresql/data:rw,size=2g \
        -e POSTGRES_USER=neha -e POSTGRES_PASSWORD=neha -e POSTGRES_DB=neha \
        -p "127.0.0.1:${port}:5432" postgres:17-alpine \
        postgres -c max_connections=300 -c fsync=off -c synchronous_commit=off -c full_page_writes=off -c autovacuum=off >/dev/null
    for _ in $(seq 1 60); do
        docker exec "$name" pg_isready -h 127.0.0.1 -p 5432 -U neha -d neha >/dev/null 2>&1 && break
        sleep 1
    done
    docker exec "$name" pg_isready -h 127.0.0.1 -p 5432 -U neha -d neha >/dev/null
    export NEHA_TEST_DATABASE_URL="postgres://neha:neha@127.0.0.1:${port}/neha"
    export NEHA_TEST_REQUIRE_POSTGRES=1
    export NEHA_PG_MAX_CONNECTIONS=5
    # The PostgreSQL suite membership lives in `.config/nextest.toml`: the
    # `postgres` and `postgres-selected-heavy` test groups select the packages
    # and integration targets that run against PostgreSQL, so the runner
    # configuration owns the selection instead of a filter in this recipe.
    # Host and Space futures grew with the compute-pool routing and archive
    # tests; keep the debug test threads off the default 2 MiB stack.
    # Process-per-test isolation through nextest avoids EMFILE on default
    # `ulimit -n 1024` while applying `.config/nextest.toml`'s `postgres-heavy`
    # concurrency cap.
    export RUST_MIN_STACK=8388608
    cargo nextest run --locked \
        -p neha-space -p neha-sql -p neha-record-sql -p neha-host \
        -p neha-deployment -p neha-app -p neha-gateway \
        --all-features --no-fail-fast \
        -E 'group(postgres) | group(postgres-selected-heavy)'

# Replay synthetic records of 10^5, 10^6, and 10^7 events and report time and
# memory. Not part of the gate: the largest record needs about 5 GB of disk.
[group('test')]
bench-replay:
    cargo bench --locked -p neha-record-sql --bench replay

# Measure live SQLite commits during one long Run, separate from replay.
[group('test')]
bench-live-commit:
    cargo bench --locked -p neha-record-sql --bench live_commit

# Run the machine-side tests with the fence switched on; needs bubblewrap (docs/building.md).
# The app's Local-Computer cases wait on the same environment, so this recipe
# runs them instead of letting them skip.
[group('test')]
test-bwrap:
    #!/usr/bin/env bash
    set -euo pipefail
    base="${TMPDIR:-/tmp}"
    xdg="$(mktemp -d "${base%/}/neha-test-xdg.XXXXXX")"
    trap 'rm -rf "$xdg"' EXIT
    export XDG_CONFIG_HOME="$xdg"
    export NEHA_CREDENTIAL="$xdg/neha/credential.json"
    export NEHA_TEST_BWRAP=1
    export RUST_MIN_STACK=8388608
    cargo nextest run --locked \
        -p neha-computer -p neha-computer-daemon -p neha-sandbox -p neha-app \
        --all-features --no-fail-fast \
        -E 'package(neha-computer) | package(neha-computer-daemon) | package(neha-sandbox) | (package(neha-app) & binary(it) & test(/cli::local_computers|cli::approvals|cli::groups|cli::files_access|cli::local_stop|an_owner_revokes_a_local_computer_and_its_daemon_stops/))'

# Build the Android APK; a release APK is signed when NEHA_ANDROID_* names a keystore.
[group('test')]
android-apk: android-deps android-ffi
    pnpm --dir apps/android run apk:release

# --- Full gates and evidence ---

# The full gate. Pull requests and main run the same recipes.
[group('ci')]
ci: checks test test-default-features

# Run a gate recipe and retain source provenance, output, and exit status.
[group('ci')]
verify evidence_dir recipe='ci':
    python3 scripts/verify.py {{quote(evidence_dir)}} {{quote(recipe)}}
