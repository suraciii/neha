# Building and verification

Keep the CLI, browser client, and Space built from the same commit or release. `just wire-types` regenerates the browser's TypeScript wire types from Rust and fails if the committed types drift.

## Requirements

- Rust, pinned by [`rust-toolchain.toml`](../rust-toolchain.toml); the MSRV is 1.95.
- `just` for the recipes in [Justfile](../Justfile).
- `cargo-deny` for the dependency policy check, installed with `cargo install cargo-deny --locked`.
- Python 3.11 or newer for the documentation and hygiene checks in `scripts/`.
- Optional locally: `kubectl` or `kustomize`, plus Python 3.11 or newer with PyYAML, for the
  rendered Cluster manifest audit. `just test-deploy` prints an explicit skip
  when they are absent; CI installs them and enforces the audit.
- Node 24 and pnpm 11 for the browser client under `ui/`.
- JDK 21 and Android SDK Platform 37 with Build-Tools 36.0.0, for the Android shell under `apps/android`.
- Docker, for the local S3 test store and the PostgreSQL suite.
- `cargo nextest`, for the tests the gate runs; `just test` also runs the doc tests.
- `bubblewrap` on Linux, for the sandbox that runs a process-local Hosted Computer's shell commands.
- Xcode with the macOS 14 SDK or later for the ScreenCaptureKit Swift bridge. The CLI deployment target is macOS 12.3 on Apple Silicon. Local Watch requires macOS 14.

SQLite and aws-lc-sys compile C code that ships inside the crates, so a build needs a C compiler. aws-lc-sys also uses cmake for some targets and build configurations. The browser client's dependencies are installed from its committed lockfile.

## Commands

`just` is the supported command surface; `just --list` prints every recipe grouped by purpose, and [Justfile](../Justfile) is the source.

### Local build and install

```bash
just doctor               # check local toolchain readiness (--json for scripts, --strict for CI tools)
just build                # build `neha` (release-fast) and `ui/dist`
just install              # build and install `neha` and UI into ~/.local (or pass a custom prefix)
just uninstall            # remove installed binary and UI (keeps NEHA_HOME)
```

`just install` and `python3 scripts/install.py` default to the `release-fast` Cargo profile (`-O2`, incremental, no LTO) and install `<prefix>/bin/neha` with `<prefix>/share/neha/ui`. `neha serve` locates the browser client in `--ui`, `NEHA_UI_DIR`, `./ui/dist`, `<executable-dir>/ui`, or `<prefix>/share/neha/ui`.

### Verification and agent helpers

```bash
just ci-changed           # run only the gate recipes affected by local changes (--dry-run, --checks-only, --json)
just fix                  # auto-format Rust and browser client sources
just codegen              # regenerate ui/src/generated wire types and desktop preload channels
just smoke                # build `neha` + UI and run the server-only end-to-end smoke check
just ui-browser-check     # deterministic real-Chromium Board lanes layout/scroll/focus gate
just checks               # the gate's fast half
just ci                   # the full gate, including the browser client
just verify ../neha-evidence   # run the gate and retain its evidence outside the repository
```

`just ci-changed` reuses `scripts/ci_changes.py` so local incremental checks match pull-request CI domain rules. `just ci` remains the required full gate before handoff; it also lints the workspace and runs the `neha-host`, `neha-deployment`, and `neha-app` unit tests with default features (no PostgreSQL, no test-support), mirroring the CI **Rust default features** job. Nightly packaging (`linux/amd64` `:nightly` container images, Linux `x86_64` binary archives, desktop installers, and the Android APK) runs in `.github/workflows/nightly.yml`.

Underlying toolchain commands when running outside `just`:

```bash
cargo build --locked --workspace
cargo nextest run --locked --workspace --all-features
cargo test --locked --workspace --all-features --doc
pnpm --dir ui install --frozen-lockfile
pnpm --dir ui build
```

## Release artifacts

To install a published release instead of building one, use [Install Neha](install.md); it lists the released assets and the container channel tags. This section produces the same layout locally.

`release.yml` builds and publishes every release asset from one tag. A `vYYYY.M.N`
or `vYYYY.M.N-beta.K` tag must equal `[workspace.package].version`, and the
workflow refuses a draft whose prerelease flag disagrees with the tag.

A local Linux release matches the workflow's layout:

```bash
pnpm --dir ui install --frozen-lockfile
pnpm --dir ui build
cargo build --locked --release -p neha-app --bin neha
mkdir -p dist/neha-2026.12.0-linux-x86_64
install -m 0755 target/release/neha dist/neha-2026.12.0-linux-x86_64/neha
cp -R ui/dist dist/neha-2026.12.0-linux-x86_64/ui
tar -C dist -czf dist/neha-v2026.12.0-linux-x86_64.tar.gz neha-2026.12.0-linux-x86_64
```

The release workflow runs the browser smoke gate against that binary before it
publishes. Locally, `just smoke` runs the server-only end-to-end smoke check
(Owner setup, bundled-UI serving, and deployment backup/verify/restore), and
`just smoke-browser` runs the full Playwright browser gate after Playwright
Chromium is installed (`pnpm --dir scripts/e2e exec playwright install chromium`):

```bash
just smoke                # server-only real entry point check
just smoke-browser        # full Playwright browser check
```

`just ui-browser-check` builds the real `BoardView` and `AllTasksView` against
a static in-memory command fixture and runs the Board lanes matrix in headless
Chromium. It needs the locked `ui/` and `scripts/e2e/` dependencies plus
`pnpm --dir scripts/e2e exec playwright install chromium` (or
`--with-deps chromium` on a fresh Linux host); a missing browser fails with
that install command rather than skipping. The command is separate
from `just ui-check` / `just ci` locally and runs in the parallel CI **UI browser gate** job.
Evidence defaults to an OS temporary directory; set `NEHA_BROWSER_GATE_OUT` to
an outside-repository path to keep `proof.json` and screenshots.

## Package the desktop app for macOS

A macOS package needs macOS 13 or later with the Xcode command line tools; the
sidecar keeps its 12.3 deployment target, but Electron 45 requires macOS 13. The
package does not cross-build on Linux. From `apps/desktop`:

```bash
pnpm install
pnpm --dir ../../ui install --frozen-lockfile
pnpm package:mac -- --arch arm64
```

The script builds the Apple Silicon release sidecar (`aarch64-apple-darwin`),
builds the UI, stages both as resources, and runs electron-builder for `dmg` and
`zip`. Use `--version YYYY.M.N` for a Stable version. The result is
`dist/Neha-<version>-mac-arm64.dmg`, `.zip`, and `latest-mac.yml`.

The build uses no Developer ID unless `CSC_LINK` and `CSC_KEY_PASSWORD` provide
a certificate. Notarization adds `APPLE_API_KEY`, `APPLE_API_KEY_ID`, and
`APPLE_API_ISSUER`, with `APPLE_API_KEY` set to the `.p8` file. The script sets
`CSC_IDENTITY_AUTO_DISCOVERY=false` when no certificate is available, so a local
run never picks up an unrelated keychain identity, appends `-preview` to a
non-nightly default version so the updater treats it as a test build, and writes
an ad-hoc-signed preview. `--publish always` requires a Stable `YYYY.M.N` version
plus signing and notarization credentials. After the app and sidecar pass the architecture,
hardened-runtime signature, `spctl`, and stapled notarization checks, the script
uploads the Apple Silicon `.dmg`, `.zip`, `.zip.blockmap`, and `latest-mac.yml`
files to the existing draft release `v<version>` with `gh`.

## S3 test store

The `neha-blob`, `neha-space`, and `neha-deployment` tests include S3 tests that need a local SeaweedFS container; [Storage](storage.md#run-the-s3-tests-locally) gives the store, the variables, and the command.

## A Computer sandbox

A Hosted Computer runs shell commands in a `bubblewrap` sandbox on Linux; a Local Computer runs them natively as the machine's own user after its owner consents and needs no package. The file tools check their own paths and never start a command; on a Local Computer they reach any path the user can, except Neha's own configuration directories. Install the package with the system's package manager:

```bash
sudo apt install bubblewrap      # Debian, Ubuntu
sudo dnf install bubblewrap      # Fedora
sudo pacman -S bubblewrap        # Arch Linux
```

The runtime's sandbox tests skip when the machine cannot start one. Set `NEHA_TEST_BWRAP=1` (or run `just test-bwrap`, which exports it) to make a missing sandbox fail them; CI sets it after installing the package.

## Evidence

`just verify <directory> [recipe]` runs the `ci` gate, or the named recipe, one recipe at a time and writes the source snapshot, tool versions, timings, and output to a new directory. The directory must be outside the repository.

A change that alters behavior is exercised through the real entry point, and the pull request records the scenario and result.
