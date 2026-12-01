# Neha for Android

The Android shell of Neha. It is a Capacitor 8 project outside the core Rust
workspace. The shell loads a Space's own origin in the system WebView, so the
browser client, its sign-in, and its session cookie stay in the Space; the app
only adds the address screen, the Back action, downloads, external links, and
the offline screen.

## What the shell adds

- **The address screen** on first launch and when Back reaches a Space's first
  page. It accepts `https://`, an invitation link, or loopback `http://` for
  development. The exact page is loaded, so an invitation's fragment reaches
  the Space's own join screen.
- **One saved Space**, because Android's WebView keeps one cookie jar and the
  app shows one Space at a time. Only the origin is saved; an invitation page
  is used once.
- **Back** follows the WebView's history, so the client's own Chat and surface
  history closes first. On the Space's first page it opens the address screen,
  and on the address screen it leaves the app.
- **External links** open in the system browser. Only the saved Space's origin
  and the shell's own pages load inside the WebView.
- **Downloads** go through Android's `DownloadManager`, carrying the Space's
  cookie, so a File lands in the system Downloads folder.
- **Offline** uses Capacitor's error page: the `error.html` here offers Try
  again and Change Space. The shell has no copy of the record.

## Requirements

- Node 24 and pnpm 11.
- JDK 21. Gradle and the Android Gradle Plugin do not support a newer JDK yet.
  Set `JAVA_HOME` to it.
- Android SDK Platform 36 and Build-Tools 36.0.0. Set `ANDROID_HOME` to the SDK;
  a `local.properties` with `sdk.dir` also works.
- The Gradle wrapper downloads Gradle 8.14.3 on the first build.

## Commands

```bash
pnpm --dir apps/android install --frozen-lockfile
pnpm --dir apps/android test              # JVM unit tests for the address rules
pnpm --dir apps/android run apk:debug    # app-debug.apk
pnpm --dir apps/android run apk:release  # signed when the signing variables are set
```

The `just` recipes wrap the same commands: `just android-deps`,
`just android-check`, and `just android-apk`. `just ci` does not build the APK;
packaging belongs to the nightly workflow and local release builds.

The APKs are written to `android/app/build/outputs/apk/debug/app-debug.apk` and
`android/app/build/outputs/apk/release/app-release.apk`.

Install a debug build on a running emulator or device with:

```bash
adb install -r apps/android/android/app/build/outputs/apk/debug/app-debug.apk
```

## Signing

A release APK is signed only when all four variables are set:

| Variable | Value |
| --- | --- |
| `NEHA_ANDROID_KEYSTORE` | Path to the release keystore |
| `NEHA_ANDROID_KEYSTORE_PASSWORD` | Keystore password |
| `NEHA_ANDROID_KEY_ALIAS` | Key alias |
| `NEHA_ANDROID_KEY_PASSWORD` | Key password |

`NEHA_ANDROID_VERSION_CODE` and `NEHA_ANDROID_VERSION_NAME` override the
defaults (`1` and `0.1.0`); a nightly build sets the code from its run number.
The keystore belongs outside the repository. Never commit it or its passwords.
Keep a backup: an installed app only updates over an APK signed with the same
key. A release built without these variables is unsigned and cannot be
installed; a debug APK is installable but is not a distributable release.

The nightly workflow reads four repository secrets: `ANDROID_KEYSTORE_BASE64`
(the keystore, base64-encoded), `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`,
and `ANDROID_KEY_PASSWORD`. Without them the workflow uploads a debug preview
APK instead of a release.

Verify a signed APK with the SDK's tools:

```bash
"$ANDROID_HOME/build-tools/36.0.0/apksigner" verify --print-certs \
  android/app/build/outputs/apk/release/app-release.apk
"$ANDROID_HOME/build-tools/36.0.0/aapt2" dump badging \
  android/app/build/outputs/apk/release/app-release.apk
```

## Test on an emulator

The shell is exercised through the real entry point, not only by unit tests.
With a local Space running, make its listener reachable inside the emulator and
open the app:

```bash
adb reverse tcp:7612 tcp:7612
adb shell am start -W -n ai.neha.android/.MainActivity
```

Enter `http://127.0.0.1:7612` or its invitation link. A local Space redirects
to its stable `neha-<hash>.localhost` host; the shell accepts that one
origin change and saves the canonical address.

## Limits

- The shell has no native push. Android's system WebView does not implement Web
  Push, so the client offers no notification control there; the installed
  browser client and the desktop app still support notifications.
- There is no in-app updater. The Space serves the client, so a Space update
  reaches the app; a shell update needs a new APK.
- A `blob:` or `data:` download has no URL for `DownloadManager`; the app
  reports that it cannot download it. Files in Chats are served over HTTPS and
  download normally.
