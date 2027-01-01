# Release identity and distribution

`[workspace.package].version` in [Cargo.toml](../Cargo.toml) is the release version authority. A Stable tag must be `vYYYY.M.N`, a Beta tag must be `vYYYY.M.N-beta.K`, and either version must equal that workspace version.

`YYYY` must be between 2026 and 2214, `M` between 1 and 12, `N` between 0 and 999, and `K` between 1 and 98, with no leading zeros.

## Release cadence, channels, and branching

- **Pure CalVer:** Every Stable release (`2026.12.4`, `2027.1.0`, etc.) is an equal normal release; Neha does not distinguish major vs. minor versions, does not use `alpha`/`rc` tiers, and ships one unified version across server images, Desktop, Android, CLI, and Relay.
- **Routine tiers:** Day-to-day delivery moves from `Nightly` (continuous `main` dogfooding) directly to `Stable` (`vYYYY.M.N`). `Beta` (`vYYYY.M.N-beta.K` / `:beta`) remains supported in the pipeline for opt-in external previews of high-risk changes rather than routine cuts.
- **One-way code flow (`main` -> `release/<YYYY.M.N>`):** Land every fix on `main` first, then cherry-pick onto `release/<YYYY.M.N>` when stabilizing a release. Never merge `release/*` back into `main`.
- **`main` version floor:** Keep `[workspace.package].version` on `main` as a valid CalVer (never `0.0.0-dev`, because plugin engine compatibility checks and Local Computer version comparisons require valid CalVer). Only bump `Cargo.toml` on `main` at a month rollover or when plugins or protocols require a higher floor.
- **Hotfixes:** Branch `release/<YYYY.M.(N+1)>` from the previous Stable tag `vYYYY.M.N`, cherry-pick the fix commit(s) from `main`, cut `YYYY.M.(N+1)`, and release as a new immutable version. Never overwrite or force-push a published tag or image.
- **Post-release sync and branch retirement:** After releasing from a `release/*` branch, sync only `CHANGELOG.md` and `CHANGELOG.zh-CN.md` back to `main` via a docs-only PR. Keep at most one active `release/*` branch and delete retired `release/*` branches once superseded.

## Platform packaging and version codes

- Desktop packaging must inject the workspace version into `extraMetadata.version`. A Beta build must package the workspace Beta version and use the Beta update channel.
- Nightly packaging must use `0.0.<N>-ci.g<sha7>`, where `N` is `GITHUB_RUN_NUMBER` from 1 to 65535 and `sha7` is the first seven characters of `GITHUB_SHA`; without CI it must use `0.0.0-ci.local`.
- The nightly workflow must pass that version name as `NEHA_ANDROID_VERSION_NAME` and `N` as `NEHA_ANDROID_VERSION_CODE`, and inject `NEHA_NIGHTLY_FEED_URL` into signed Android Nightly builds. Signed Android Nightly APKs and `android-latest.json` publish to the public R2 feed at `/nightly/` only from a signed release build on `main`; debug APKs skip publication, and Actions Artifacts remain available for manual download. Desktop Nightly packages publish to the public R2 feed after their smoke checks pass, while Actions Artifacts remain available for manual download. Unsigned macOS Nightly builds omit update metadata and do not move the R2 pointer.
- Android must receive the workspace version as `versionName`. Its `versionCode` must be `(YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P`, where `P` is `K` for a Beta and `99` for a Stable release, staying a positive signed 32-bit integer. The formula stays strictly increasing through `N = 999` and `K = 98`, and every Beta code stays below its Stable code.

## Release workflow and assets

The release workflow validates the tag format, confirms the tagged commit is on `main` (or the matching `release/<YYYY.M.N>` branch derived from the tag) with green `ci.yml` and `cross-platform.yml` runs on that branch, and validates `[workspace.package].version` before creating or updating the draft release from `CHANGELOG.zh-CN.md` and `CHANGELOG.md` via `scripts/release_prep.py render-notes`. The release stays a draft until every platform build, smoke check, signed manifest verification, and asset-set check succeeds.

| Platform | Required release assets |
| --- | --- |
| Windows | `Neha-Setup-<version>.exe`, `Neha-Setup-<version>.exe.blockmap`, `latest.yml`, `neha-v<version>-windows-x86_64.tar.gz`, `neha-v<version>-windows-x86_64.tar.gz.sha256` |
| macOS (Apple Silicon) | `Neha-<version>-mac-arm64.dmg`, `Neha-<version>-mac-arm64.zip`, `Neha-<version>-mac-arm64.zip.blockmap`, `latest-mac.yml`, `neha-v<version>-darwin-arm64.tar.gz`, `neha-v<version>-darwin-arm64.tar.gz.sha256` |
| Android | `Neha-<version>-release.apk`, `android-latest.json` |
| Linux | `neha-v<version>-linux-x86_64.tar.gz`, `neha-v<version>-linux-x86_64.tar.gz.sha256`, `neha-v<version>-linux-aarch64.tar.gz`, `neha-v<version>-linux-aarch64.tar.gz.sha256`, `neha-relay-v<version>-linux-x86_64.tar.gz`, `neha-relay-v<version>-linux-x86_64.tar.gz.sha256`, `neha-relay-v<version>-linux-aarch64.tar.gz`, `neha-relay-v<version>-linux-aarch64.tar.gz.sha256` |
| Manifest | `manifest.json`, `manifest.json.sig` |
| Containers | `neha-worker`, `neha-worker-bin`, `neha-space`, `neha-supervisor`, `neha-supervisor-k8s`, `neha-relay` (`linux/amd64` + `linux/arm64`) in GHCR |

- Publishing must change the draft to published in one transition with non-empty release notes, and Beta release notes must carry the `neha deployment backup` preview warning. A Beta must publish as a prerelease with `latest` false; a Stable must publish as not a prerelease, with `latest` set only when it is the newest Stable release.
- Missing Android signing secrets must fail the release job; a debug APK must not substitute for the signed release APK.
- Missing `NEHA_RELEASE_SIGNING_KEY` must fail the `publish` job, and the generated `manifest.json.sig` must verify against the compiled-in `OFFICIAL_RELEASE_PUBKEY` before upload.
- Container jobs merge and smoke-test only the immutable `<version>` multi-architecture manifests. Channel tags (`:latest` and `:beta`) are promoted only after every platform asset and signature check passes. A Beta moves `:beta` only when no newer published Beta or Stable release exists; a Stable moves `:latest` only when it is the newest Stable release, and moves `:beta` only when no newer published Beta or Stable release exists.

### Standalone CDN binary distribution (`distribute-cdn.yml`)

GitHub Releases remain the immutable source of truth for all 23 signed release assets. When repository variable `NEHA_RELEASE_BASE_URL` (for example `https://dl.example.com/releases`) and the `RELEASE_R2_*` secrets (`RELEASE_R2_BUCKET`, `RELEASE_R2_ENDPOINT`, `RELEASE_R2_ACCESS_KEY_ID`, `RELEASE_R2_SECRET_ACCESS_KEY`) are configured:

- **Compile-time injection:** `release.yml` injects `NEHA_RELEASE_BASE_URL` into Desktop packaging (`<base>/desktop` generic `electron-updater` feed), Android (`BuildConfig.RELEASE_BASE_URL`), and Rust binaries/containers (`neha::build_info::release_base_url()`, consumed by Local Computer updates, SSH upgrade, `neha downloads sync`, and Web client download links). Leaving `NEHA_RELEASE_BASE_URL` unset keeps all clients on GitHub Releases with zero changes.
- **Decoupled verification and sync:** `.github/workflows/distribute-cdn.yml` runs automatically after `publish` in `release.yml` and after `promote` in `release-promote.yml` via `workflow_call`, and can also be triggered independently via `workflow_dispatch` to retry, backfill older releases, pre-stage a Draft (`update_latest=false`), or roll back CDN pointers (`force_latest=true`). It holds read-only repository permissions (no signing secrets), downloads all 23 assets from GitHub Releases, verifies `manifest.json.sig` against compiled-in `OFFICIAL_RELEASE_PUBKEY` and every file's SHA-256, then uploads in strict atomic order:
  1. Immutable versioned assets (`download/v<version>/*` and `desktop/<installer/zip/blockmap>`) with `Cache-Control: public, max-age=31536000, immutable`.
  2. Mutable channel pointers last (`latest/download/manifest.json`, `latest/download/manifest.json.sig`, `latest/download/android-latest.json`, `latest/stable.json`, `desktop/latest*.yml`, and Beta pointers when applicable) with `Cache-Control: no-cache`.
- **Filename versioning rule:** Distributable installers and archives always carry their immutable version in the filename so CDN objects stay safely cacheable and `electron-updater` / Android / `neha downloads sync` never collide; extracted executables inside archives keep unversioned names (`neha`, `neha-relay`); external website links should resolve `latest/stable.json` (or redirect to the versioned asset).

### Non-release binary downloads (Nightly / CI Artifacts)

GitHub Actions Artifacts retain non-release Nightly and PR builds for 5 days (requiring an authenticated GitHub CLI session). Humans and agents can fetch and SHA-256-verify any platform bundle with:

```bash
just nightly-download linux          # or: windows, macos, android, all
just nightly-download android --run-id <run-id> --out /tmp/neha-nightly --json
```

### Progressive same-image rollout (`keep_draft=true` + `release-promote.yml`)

When an operator wants to soak the exact immutable `ghcr.io/suraciii/*:<version>` container images before exposing the public GitHub Release and `:latest` channel tags:

1. Dispatch `.github/workflows/release.yml` with `tag=v<version>` and `keep_draft=true`. This runs the full build, smoke, signing, and 23-asset verification pipeline into the Draft Release and publishes only the immutable `:<version>` multi-architecture container manifests—without moving `:latest`/`:beta`, publishing the GitHub Release, or firing downstream deployment webhooks.
2. Deploy and verify `ghcr.io/suraciii/*:<version>` on staging and/or hosted production.
3. Dispatch `.github/workflows/release-promote.yml` with `tag=v<version>` (and `notify_deploy=false` if hosted production already runs `<version>`, or `true` to fire `neha-release-published`). `release-promote.yml` re-verifies tag provenance, all 23 draft assets, the Ed25519 manifest signature against `OFFICIAL_RELEASE_PUBKEY` (without mounting any signing key), and all 6 multi-architecture GHCR manifests, then promotes `:latest`/`:beta` and flips the Draft Release to Published with zero rebuild.

Keep the unpromoted Draft window short once hosted servers run `<version>`, because Local Computers and clients fetch `manifest.json` from the published GitHub Release.

## Cutting a release

For drafting user-facing bilingual release notes and walking through human confirmation before cutting, follow [release-neha](../.agents/skills/release-neha/SKILL.md).

1. Prepare a version bump and cut both `CHANGELOG.md` and `CHANGELOG.zh-CN.md` on `main` or `release/<YYYY.M.N>`:

   ```bash
   just release-cut <version>
   cargo metadata --format-version 1 > /dev/null
   just release-notes <version> --previous-tag <prev-tag>
   ```

2. Land the commit on `main` (via reviewed PR) or push `release/<YYYY.M.N>` (shared by Stable `vYYYY.M.N` and Beta `vYYYY.M.N-beta.K` tags), and wait for `CI` and `Cross-platform` to pass on the target commit.
3. Verify local and GitHub release readiness before tagging:

   ```bash
   just release-check --online
   ```

4. Publish via either mode:
   - **Standard one-shot publish:** push the annotated tag to trigger `.github/workflows/release.yml` (publishes immediately once all builds and checks pass):

     ```bash
     git tag -a v<version> -m "Release v<version>"
     git push origin v<version>
     ```

   - **Progressive same-image rollout:** dispatch `.github/workflows/release.yml` on the verified branch (`main` or `release/<YYYY.M.N>`) with `keep_draft=true` (do not push the tag manually, because a tag push triggers immediate publishing; `release.yml` creates the annotated tag itself via `GITHUB_TOKEN` after verifying branch ancestry, green CI, and `Cargo.toml`):

     ```bash
     gh workflow run release.yml --ref <main|release/YYYY.M.N> -f tag=v<version> -f keep_draft=true
     ```

     After deploying and soaking `ghcr.io/suraciii/*:<version>`, promote the verified draft without rebuilding:

     ```bash
     gh workflow run release-promote.yml -f tag=v<version> -f notify_deploy=false
     ```

     Pass `-f notify_deploy=true` (the default) if the downstream deployment repository should deploy `<version>` upon promotion.

5. If the release was cut on `release/<YYYY.M.N>`, open a docs-only PR syncing `CHANGELOG.md` and `CHANGELOG.zh-CN.md` back to `main`, and delete any superseded remote `release/*` branch.

## Fix-forward releases and emergency yanks

Fix forward by default: when a published release has a defect, cut `vYYYY.M.(N+1)` through the hotfix branch flow above and run the normal release flow. Space database migrations are forward-only, so upgraded deployments cannot safely downgrade by reinstalling an older release.

For a severe blocking defect, yank the faulty release to stop new downloads and container pulls:

1. **Stop the GitHub Release**: convert the faulty Release to a Draft, or delete the Release while keeping its Git Tag for audit. Never force-move or overwrite the tag. GitHub's `releases/latest` then falls back to the previous published Stable release, and already-upgraded clients stay on the faulty version rather than downgrading into an incompatible schema.
2. **Move GHCR `:latest` back**: point `:latest` at the previous published Stable version for every image in the release set:

   ```bash
   PREVIOUS_VERSION=<previous-version>
   for image in neha-worker neha-worker-bin neha-space neha-supervisor neha-supervisor-k8s neha-relay; do
     docker buildx imagetools create \
       -t "ghcr.io/suraciii/${image}:latest" \
       "ghcr.io/suraciii/${image}:${PREVIOUS_VERSION}"
   done
   ```

   Deployments pinned to an immutable version tag must redeploy that previous version explicitly.
3. **Move CDN channel pointers back (when CDN is enabled)**: re-point `/latest/` and `/desktop/latest*.yml` at the previous published Stable release without rebuilding:

   ```bash
   gh workflow run distribute-cdn.yml -f tag=v<previous-version> -f update_latest=true -f force_latest=true
   ```

4. **Publish the hotfix**: cut `vYYYY.M.(N+1)` (skipping the faulty number) through the normal release flow. Do not reuse the yanked version or tag.

The container images never self-update, and rolling back a tag does not roll back a database migration. Restore from backup when data compatibility is in doubt.
