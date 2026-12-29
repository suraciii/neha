# Release identity and distribution

`[workspace.package].version` in [Cargo.toml](../Cargo.toml) is the release version authority. A Stable tag must be `vYYYY.M.N`, a Beta tag must be `vYYYY.M.N-beta.K`, and either version must equal that workspace version.

`YYYY` must be between 2026 and 2214, `M` between 1 and 12, `N` between 0 and 999, and `K` between 1 and 98, with no leading zeros.

## Platform packaging and version codes

- Desktop packaging must inject the workspace version into `extraMetadata.version`. A Beta build must package the workspace Beta version and use the Beta update channel.
- Nightly packaging must use `0.0.<N>-ci.g<sha7>`, where `N` is `GITHUB_RUN_NUMBER` from 1 to 65535 and `sha7` is the first seven characters of `GITHUB_SHA`; without CI it must use `0.0.0-ci.local`.
- The nightly workflow must pass that version name as `NEHA_ANDROID_VERSION_NAME` and `N` as `NEHA_ANDROID_VERSION_CODE`, and must upload only Actions Artifacts.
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
- Container jobs merge and smoke-test only the immutable `<version>` multi-architecture manifests. Channel tags (`:latest` and `:beta`) are promoted inside `publish` only after every platform asset and signature check passes. A Beta moves `:beta` only when no newer published Beta or Stable release exists; a Stable moves `:latest` only when it is the newest Stable release, and moves `:beta` only when no newer published Beta or Stable release exists.
- Dispatching `release.yml` with `keep_draft=true` runs the full build, smoke, signing, and 23-asset verification pipeline into the draft release without promoting GHCR channel tags, publishing the GitHub Release, or firing downstream deployment webhooks.

## Cutting a release

For drafting user-facing bilingual release notes and walking through human confirmation before cutting, follow [release-neha](../.agents/skills/release-neha/SKILL.md).

1. Prepare a version bump and cut both `CHANGELOG.md` and `CHANGELOG.zh-CN.md` when advancing to a new version:

   ```bash
   just release-cut <version>
   cargo metadata --format-version 1 > /dev/null
   just release-notes <version> --previous-tag <prev-tag>
   ```

2. Merge the release-cut PR to `main` (or push the matching `release/<YYYY.M.N>` branch, which is shared by Stable `vYYYY.M.N` and Beta `vYYYY.M.N-beta.K` tags) and wait for `CI` and `Cross-platform` to pass on the target commit.
3. Verify local and GitHub release readiness before tagging:

   ```bash
   just release-check --online
   ```

4. Create and push the annotated release tag (`v<version>`) to trigger `.github/workflows/release.yml`:

   ```bash
   git tag -a v<version> -m "Release v<version>"
   git push origin v<version>
   ```
