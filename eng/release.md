# Release identity and distribution

`[workspace.package].version` in [Cargo.toml](../Cargo.toml) is the release version authority. A Stable tag must be `vYYYY.M.N`, a Beta tag must be `vYYYY.M.N-beta.K`, and either version must equal that workspace version.

`YYYY` must be between 2026 and 2214, `M` between 1 and 12, `N` between 0 and 999, and `K` between 1 and 98, with no leading zeros.

## Platform packaging and version codes

- Desktop packaging must inject the workspace version into `extraMetadata.version`. A Beta build must package the workspace Beta version and use the Beta update channel.
- Nightly packaging must use `0.0.<N>-ci.g<sha7>`, where `N` is `GITHUB_RUN_NUMBER` from 1 to 65535 and `sha7` is the first seven characters of `GITHUB_SHA`; without CI it must use `0.0.0-ci.local`.
- The nightly workflow must pass that version name as `NEHA_ANDROID_VERSION_NAME` and `N` as `NEHA_ANDROID_VERSION_CODE`, and must upload only Actions Artifacts.
- Android must receive the workspace version as `versionName`. Its `versionCode` must be `(YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P`, where `P` is `K` for a Beta and `99` for a Stable release, staying a positive signed 32-bit integer. The formula stays strictly increasing through `N = 999` and `K = 98`, and every Beta code stays below its Stable code.

## Release workflow and assets

The release workflow must validate the tag and workspace version before it creates a draft, and keep the release draft until every platform job succeeds and every required asset is present.

| Platform | Required release assets |
| --- | --- |
| Windows | `Neha-Setup-<version>.exe`, `Neha-Setup-<version>.exe.blockmap`, `latest.yml` |
| Android | `Neha-<version>-release.apk`, `android-latest.json` |
| Linux | `neha-v<version>-linux-x86_64.tar.gz`, `neha-v<version>-linux-x86_64.tar.gz.sha256`, `neha-v<version>-linux-aarch64.tar.gz`, `neha-v<version>-linux-aarch64.tar.gz.sha256` |
| Containers | `neha-worker`, `neha-space`, `neha-supervisor`, `neha-supervisor-k8s` in GHCR |

- Publishing must change the draft to published in one transition with non-empty release notes, and Beta release notes must carry the `neha deployment backup` preview warning. A Beta must publish as a prerelease with `latest` false; a Stable must publish as not a prerelease, with `latest` set only when it is the newest Stable release.
- Missing Android signing secrets must fail the release job; a debug APK must not substitute for the signed release APK.
- Container images must carry the immutable `<version>` tag. A Beta must move `:beta` only when no newer published Beta or Stable release exists; a Stable must move `:latest` only when it is the newest Stable release, and must move `:beta` only when no newer published Beta or Stable release exists.
