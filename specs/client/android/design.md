# Android client

[product.md](product.md) states what the Android shell shows. This document states WebView isolation, QR boundaries, APK manifest validation, download verification, and system installer handoff.

## Authority

Owned by client. Wraps [Client](../design.md); versioning, `versionCode`, signing, and release assets live in [release.md](../../../eng/release.md).

## Laws

1. Only app-owned chooser and retry views MAY access the native shell plugin, QR scanner, or update controls; Space and provider sign-in WebViews MUST receive no JavaScript bridge.
2. The shell MUST construct the APK download URL exclusively from the official GitHub Releases pattern and MUST reject any URL from a manifest.
3. The shell MUST verify exact byte size and SHA-256 digest before renaming an APK or submitting it to `PackageInstaller`.
4. The shell MUST NOT expose an APK through `FileProvider` or `ACTION_VIEW`.

## WebView isolation, saved Spaces, and QR scanning

- **WebView & Spaces**: Space views load in Android system WebView with no native bridge; provider sign-in shares cookies without a native interface. Saved Spaces cap at 20 hostname-unique entries, and Switch and Remove MUST require exact origin equality.
- **QR scanner**: Only the chooser scans QR codes via on-device CameraX and ZXing (`QR_CODE` only, no Google Play Services). Scanned strings MUST pass Space address parsing preserving `/connect` queries and invitation paths or fragments.

## Update manifest and download verification

- **Manifest**: `android-latest.json` MUST carry exact `version`, advancing `versionCode`, satisfied `minSdk`, matching `apk` (`Neha-<version>-release.apk`), `size` (1 byte to 128 MiB), and lowercase `sha256`, never `url`. Release signing computes `size` and `sha256`; clients MUST reject missing, extra, mistyped, or inconsistent fields before downloading.
- **URL & streaming**: URLs MUST build as `https://github.com/suraciii/neha/releases/download/v${version}/${apk}` over HTTPS redirects only, and only non-debuggable `stable` or `beta` builds MAY check automatically. Downloads stream into app-private `cacheDir/updates/` enforcing `size`, the 128 MiB cap, and SHA-256; mismatches MUST delete partial files, renaming `.part` only after both pass.

## System installer handoff

- **Installer & intents**: Installs MUST use a `PackageInstaller` full-install session (API 34+ update ownership; API 26+ unknown-app permission). The status intent MUST name the app package explicitly with a non-exported receiver, and every mutable `PendingIntent` MUST be explicit and package-scoped.
