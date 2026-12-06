# Building and verification

## Requirements

- Rust, pinned by [`rust-toolchain.toml`](../rust-toolchain.toml); the MSRV is 1.94.
- `just` for the recipes in [Justfile](../Justfile).
- `cargo-deny` for the dependency policy check, installed with `cargo install cargo-deny --locked`.
- Python 3 for the documentation and hygiene checks in `scripts/`.
- Optional locally: `kubectl` or `kustomize`, plus Python 3 with PyYAML, for the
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

## S3 test store

The `neha-space` tests include S3 tests that need a local SeaweedFS container; [Storage](storage.md#run-the-s3-tests-locally) gives the store, the variables, and the command.

## A Computer sandbox

In granted mode a Local Computer runs shell commands in a `bubblewrap` sandbox on Linux; a Hosted Computer runs them in a minimal one on the Space's machine. A Bot with full access starts no sandbox. The file tools check write paths themselves and never start a command. Install the package with the system's package manager:

```bash
sudo apt install bubblewrap      # Debian, Ubuntu
sudo dnf install bubblewrap      # Fedora
sudo pacman -S bubblewrap        # Arch Linux
```

The runtime's sandbox tests skip when the machine cannot start one. Set `NEHA_TEST_BWRAP=1` to make a missing sandbox fail them; CI sets it after installing the package.

## Evidence

`just verify <directory> [recipe]` runs the `ci` gate, or the named recipe, one recipe at a time and writes the source snapshot, tool versions, timings, and output to a new directory. The directory must be outside the repository.

A change that alters behavior is exercised through the real entry point, and the pull request records the scenario and result.
