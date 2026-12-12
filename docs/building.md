# Building and verification

The Command surface protocol is version 30. `just wire-types` regenerates the browser's wire types from Rust and fails if the committed TypeScript drifts.

## Requirements

- Rust, pinned by [`rust-toolchain.toml`](../rust-toolchain.toml); the MSRV is 1.94.
- `just` for the recipes in [Justfile](../Justfile).
- `cargo-deny` for the dependency policy check, installed with `cargo install cargo-deny --locked`.
- Python 3.11 or newer for the documentation and hygiene checks in `scripts/`.
- Optional locally: `kubectl` or `kustomize`, plus Python 3.11 or newer with PyYAML, for the
  rendered Cluster manifest audit. `just test-deploy` prints an explicit skip
  when they are absent; CI installs them and enforces the audit.
- Node 24 and pnpm 11 for the browser client under `ui/`.
- JDK 21 and Android SDK Platform 36 with Build-Tools 36.0.0, for the Android shell under `apps/android`.
- Docker, for the local S3 test store and the PostgreSQL suite.
- `cargo nextest`, for the tests the gate runs; `just test` also runs the doc tests.
- `bubblewrap` on Linux, for the sandbox that runs a Computer's shell commands, Local or Hosted.
- Xcode with the macOS 14 SDK or later for the ScreenCaptureKit Swift bridge. The CLI deployment target is macOS 12.3 on Intel and Apple Silicon. Local Watch requires macOS 14.

SQLite and aws-lc-sys compile C code that ships inside the crates, so a build needs a C compiler. aws-lc-sys also uses cmake for some targets and build configurations. The browser client's dependencies are installed from its committed lockfile.

## Commands

```bash
cargo build --locked --workspace
cargo nextest run --locked --workspace --all-features
cargo test --locked --workspace --all-features --doc
pnpm --dir ui install --frozen-lockfile
pnpm --dir ui build
```

`just` is the supported command surface; `just --list` prints every recipe with its comment, and the [Justfile](../Justfile) is the source. Three recipes matter most:

```bash
just checks               # the gate's fast half
just ci                   # the full gate, including the browser client
just verify ../neha-evidence   # run the gate and retain its evidence outside the repository
```

`just ci` does not build the Android APK; a release build is signed, and
packaging belongs to the nightly workflow or a local release build.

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
publishes. The same gate runs locally when Playwright is available:

```bash
pnpm --dir scripts/e2e install --frozen-lockfile
pnpm --dir scripts/e2e exec playwright install chromium
NEHA_SMOKE_BINARY=target/release/neha NEHA_SMOKE_UI=ui/dist \
  node scripts/e2e/smoke.mjs
```

`node scripts/e2e/smoke.mjs --server-only` runs the same real entry point
without a browser: Owner setup, bundled-UI serving, and deployment
backup/verify/restore through the HTTP API and the `neha` binary.

## Package the desktop app for macOS

A macOS package needs macOS 13 or later with the Xcode command line tools; the
sidecar keeps its 12.3 deployment target, but Electron 45 requires macOS 13. The
package does not cross-build on Linux. From `apps/desktop`:

```bash
pnpm install
pnpm --dir ../../ui install --frozen-lockfile
pnpm package:mac -- --arch arm64
```

The script builds the release sidecar (`aarch64-apple-darwin`), builds the UI,
stages both as resources, and runs electron-builder for `dmg` and `zip`. Use
`--arch x64` for `x86_64-apple-darwin`; run `rustup target add
x86_64-apple-darwin` first on Apple Silicon. Use `--version YYYY.M.N` for a Stable
version. The result is `dist/Neha-<version>-mac-<arch>.dmg` and `.zip`.

The build uses no Developer ID unless `CSC_LINK` and `CSC_KEY_PASSWORD` provide
a certificate. Notarization adds `APPLE_API_KEY`, `APPLE_API_KEY_ID`, and
`APPLE_API_ISSUER`, with `APPLE_API_KEY` set to the `.p8` file. The script sets
`CSC_IDENTITY_AUTO_DISCOVERY=false` when no certificate is available, so a local
run never picks up an unrelated keychain identity, appends `-preview` to a
non-nightly default version so the updater treats it as a test build, and writes
an ad-hoc-signed preview. `--publish always` requires a Stable `YYYY.M.N` version
plus signing and notarization credentials. After the app and sidecar pass the architecture,
hardened-runtime signature, `spctl`, and stapled notarization checks, the script
uploads the architecture-specific `.dmg`, `.zip`, and `.zip.blockmap` files to
the existing draft release `v<version>` with `gh` (the merged dual-architecture
`latest-mac.yml` belongs to the release workflow).

## S3 test store

The `neha-space` and `neha-host` tests include S3 tests that need a local SeaweedFS container; [Storage](storage.md#run-the-s3-tests-locally) gives the store, the variables, and the command.

## A Computer sandbox

In granted mode a Local Computer runs shell commands in a `bubblewrap` sandbox on Linux; a Hosted Computer runs them in a minimal one on the Space's machine. A Bot with full access starts no sandbox. The file tools check write paths themselves and never start a command. Reads are allowlisted in the same sandbox: the Bot's own directory, the folders its owner granted, the selected toolchain, and the system runtime; the machine user's home and the Computer's configuration stay unreadable. Install the package with the system's package manager:

```bash
sudo apt install bubblewrap      # Debian, Ubuntu
sudo dnf install bubblewrap      # Fedora
sudo pacman -S bubblewrap        # Arch Linux
```

The runtime's sandbox tests skip when the machine cannot start one. Set `NEHA_TEST_BWRAP=1` to make a missing sandbox fail them; CI sets it after installing the package.

## Evidence

`just verify <directory> [recipe]` runs the `ci` gate, or the named recipe, one recipe at a time and writes the source snapshot, tool versions, timings, and output to a new directory. The directory must be outside the repository.

A change that alters behavior is exercised through the real entry point, and the pull request records the scenario and result.
