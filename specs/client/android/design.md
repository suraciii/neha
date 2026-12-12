# Android client

[product.md](product.md) states what the Android shell shows. This document states WebView isolation, QR scanning boundaries, APK manifest validation, download verification, and system installer handoff.

## Authority

Owned by client. The Android host wraps [Client](../design.md). Release versioning, `versionCode` formulas, signing requirements, and release assets live in [release.md](../../../eng/release.md).

## Laws

1. Only app-owned chooser and retry views MAY access the native shell plugin, QR scanner, or update controls; Space and provider sign-in WebViews MUST receive no JavaScript bridge.
2. The shell MUST construct the APK download URL exclusively from the official GitHub Releases pattern and MUST reject any URL from a manifest.
3. The shell MUST verify exact byte size and SHA-256 digest before renaming an APK or submitting it to `PackageInstaller`.
4. The shell MUST NOT expose an APK through `FileProvider` or `ACTION_VIEW`.

## WebView isolation, saved Spaces, and QR scanning

- **WebView isolation**: Space views load the Space origin directly in Android system WebView with no native JavaScript interface or Capacitor bridge. Provider sign-in windows share the cookie jar without a native interface and close on callback; only app-owned chooser and retry views bind the native shell plugin.
- **Saved Space bounds**: Saved Spaces cap at 20 entries keyed one per hostname to match WebView's scheme- and port-shared cookie jar. Switch and Remove MUST require exact saved origin equality.
- **QR scanner**: Only the chooser scans QR codes, using on-device CameraX with ZXing core (`QR_CODE` only) and no Google Play Services. Camera permission requests on tap (refusal keeps typed entry), and scanned strings MUST pass `SpaceAddress.parse` preserving `/connect?pair=…` or invitation paths and fragments.

## Update manifest and download verification

`android-latest.json` is the Android distribution manifest. It MUST contain exactly these fields and MUST NOT contain a `url` field:

| Field | Contract |
| --- | --- |
| `version` | Stable `YYYY.M.N` or Beta `YYYY.M.N-beta.K` CalVer version with no prefix or leading zeros |
| `versionCode` | Positive integer from [release.md](../../../eng/release.md); an update MUST exceed the installed code |
| `minSdk` | Positive integer; the device SDK MUST meet or exceed it |
| `apk` | `Neha-<version>-release.apk`; embedded version MUST equal `version` with no leading zeros |
| `size` | Exact APK byte count, greater than zero and no greater than 128 MiB |
| `sha256` | Lowercase hexadecimal SHA-256 digest of those exact APK bytes |

- **Manifest integrity**: The release job MUST compute `size` and `sha256` from the signed APK. The client MUST reject missing, extra, mistyped, or inconsistent fields before downloading.
- **URL & redirects**: The client MUST construct the download URL as `https://github.com/suraciii/neha/releases/download/v${version}/${apk}` and MUST follow HTTPS redirects only.
- **Build channel & track**: `BuildConfig.UPDATE_CHANNEL` defaults to `stable` (release) or `debug` (debug; `NEHA_ANDROID_UPDATE_CHANNEL` overrides tests), and only non-debuggable `stable` or `beta` builds MAY check automatically. Receive-Beta scans Releases for the greatest Beta or Stable; off reads Stable `latest` (404 before first Stable means no update).
- **Verified streaming**: Downloads MUST stream into app-private `cacheDir/updates/`, enforcing manifest `size` and the 128 MiB cap while computing SHA-256 over received bytes. Any mismatch MUST delete partial and failed files; `.part` renames to final only after both checks pass.

## System installer handoff

- **Session & permissions**: Installs MUST use a `PackageInstaller` full-install session. API 34+ MUST request update ownership, and API 26+ MUST obtain unknown-app installation permission before submitting.
- **Intent scoping**: The status intent MUST name the app package explicitly with a non-exported receiver. Every mutable `PendingIntent` MUST be explicit and package-scoped.
