# Neha for Android

The Android shell of Neha. It is a Capacitor 9 project outside the core Rust
workspace. The shell loads a Space's own origin in a WebView, so the browser
client, its sign-in, and its session cookie stay in the Space; the app only adds
the Space chooser, the Back action, downloads, external links, and the offline
screen.

The Space runs in a WebView of its own, without Capacitor's bridge. The bundled
chooser and error pages run in Capacitor's WebView and are the only pages that
may call the shell plugin. Both WebViews share Android's cookie jar, so the
Space's session and a provider sign-in still work.

## What the shell adds

- **The Space chooser** on first launch and when Back reaches a Space's first
  page. First launch offers scanning or entering an address, with a guide to
  finding the code. A saved Space opens from its row; the row menu offers
  removal. The list keeps hostnames, non-default ports, direct connection names
  and the current marker. Adding is disabled when all 20 slots are occupied.
  The address form accepts `https://`, an invitation link, or loopback `http://`
  for development. The exact page is loaded, so an invitation's fragment
  reaches the Space's own join screen.
- **Scan to connect.** The chooser can scan the
  `https://<external-origin>/connect?pair=...` QR code from the desktop's
  Connect a phone dialog. Camera access is requested only for that tap; the
  scanned text goes through the same address rules and saved-Space flow as a
  typed address, and the Space WebView still has no native bridge.
- **A plain Space WebView.** The remote page gets no Capacitor bridge and no
  privileged JavaScript interface; it may use its own client and session, not
  the shell's native operations. Only the active Space's exact origin may use
  two write-only channels: `nehaExportDownload`, which saves generated files to
  Downloads and cannot reach saved Spaces or shell controls, and
  `nehaVoiceCall`, which accepts nothing but `{"event":"started"}` and
  `{"event":"ended"}` (`VoiceCallSignal`). A local Space's first canonical
  redirect falls back to `data:` links until the next navigation.
- **Edge-to-edge Space surface.** On Android System WebView 144 and later, the
  Space page draws behind the status bar and receives the real top system-bar
  and display-cutout inset as `env(safe-area-inset-top)`. The shell consumes
  left and right insets natively, leaves bottom and IME insets to the WebView,
  and keeps the top safe area native while the update banner is visible or
  when the page cannot confirm a resolved theme and `--safe-top` reading.
  Older WebViews keep the native top inset. The shell reads the visible page's
  resolved `data-theme` to match status and navigation icon contrast; the
  Space page gets no native bridge.
- **Voice conversations keep going in the background.** When the Space page
  opens a live voice conversation it tells the shell over `nehaVoiceCall`, and
  the shell starts a `microphone` foreground service (`VoiceCallService`) with
  a quiet ongoing notification on its own low-importance channel. While the
  conversation is live `onPause` leaves the Space WebView and a direct Space's
  bridge running, so the microphone and the Space's socket survive switching
  apps or locking the screen; ending the conversation applies the pause that
  was skipped. The notification's **Hang up** action goes directly to the
  service, stops the keep-alive, and tells the page through a
  `neha:voice-call-stop` event without opening the app or requiring the screen
  to be unlocked; its intent carries a token only the process knows, so another
  app cannot forge it. The service starts only while the app is in the
  foreground and `RECORD_AUDIO` is granted (Android 12+ refuses a background
  start and Android 14+ throws without the permission); a refused start leaves the
  conversation running without keep-alive. A new document in the WebView, a
  Space switch, or leaving the Space ends the conversation's keep-alive as
  well, and the service never carries conversation content.
  Android 13+ asks for notification permission only when the User enables
  notifications for a Space in the chooser; starting a voice call does not
  prompt. Without that permission Android can hide the call notification and
  its **Hang up** action, while the in-app **Hang up** still ends the call.
  Allow notifications for Neha in Android's app settings to keep the action
  available.
- **Saved Spaces**, up to 20, with one active Space at a time. Android's cookie
  jar is scoped by hostname rather than port or scheme, so another address for
  the same hostname is refused rather than silently replacing the saved origin.
  Switch and Remove accept only the exact saved origin. Only the origin is
  saved; an invitation page is used once. Remove signs this device out with a
  best-effort `POST /api/logout/space` and clears the Space session cookies it can
  see, but the local entry is removed even if sign-out fails or cannot be
  confirmed. Cookies on other paths, such as an MCP sign-in nonce, may remain.
  Remove never leaves or deletes the Space. Removing the active Space returns to
  the chooser, and removing the last saved Space restores the connection screen.
- **Back** steps the client's own route history, so an open Chat, library, or
  other surface closes first. On the Space's first page it opens the chooser,
  where it dismisses each open sheet or confirmation, then returns from adding
  a Space to the list before leaving the app.
- **External links** open in the system browser. The Space's pages stay in
  their WebView; a provider sign-in page gets a temporary window of its own or
  the system browser.
- **External OIDC and MCP sign-in via Chrome Custom Tabs.** Same-origin
  `/api/host/oauth/<provider>/start` navigations and unauthenticated
  `/space-invite#<token>` links on deployments with external providers start a
  `/api/host/connect` handoff (keeping `__Secure-neha_connect` strictly in
  memory), open Chrome Custom Tabs (falling back to the default browser), and
  return through the zero-secret `neha://auth-done` deep link. A ticketed MCP
  sign-in bind URL (`/api/mcp/signin/bind`) opens in the same Chrome Custom
  Tabs / system-browser path with an app-return marker, and its finished page
  returns through `neha://auth-done`; a bind URL without a ticket and account
  linking (`/api/host/oauth/{provider}/link`) stay in their existing in-app
  flows.
- **Deep links and system Share.** The activity accepts `neha://join`,
  `neha://open`, `neha://auth-done`, and plain-text `ACTION_SEND` shares
  carrying an `https://` URL. Unknown origins and `neha://join` codes always ask
  for confirmation in a native dialog before saving or redeeming.
- **Built-in and UnifiedPush notifications.** App settings offers a Notifications
  entry for any saved Space. A Hosted HTTPS Space uses built-in notifications by
  default, with no third-party app: the shell creates a per-Space capability
  channel on the deployment's advertised Push Relay, subscribes the Space to its
  `push_url`, and multiplexes all Spaces sharing one relay over one HTTPS SSE
  stream in a `remoteMessaging` foreground service with a quiet ongoing
  notification. Turning **Real-time notifications** off stops the service and
  falls back to a 15-minute WorkManager poll/ACK cadence. The panel reports
  battery-optimization state and links to system battery settings. Installed
  UnifiedPush distributors are listed alongside built-in notifications in the
  method picker. Per-Space push toggles work with whichever method is selected;
  Local loopback and Direct Spaces use a **Custom Push Relay** (relay address +
  invite token in the Notifications panel, for a self-hosted `neha-relay` with
  `[push]` enabled) or keep the UnifiedPush and browser Home Screen guidance.
  Enabling built-in or UnifiedPush for a Direct Space performs only the short
  foreground bridge subscription; the ongoing SSE/poll then goes straight to
  the relay or distributor, so the 20-second P2P disconnect is unchanged. The
  protocol parser, backoff, and ACK batching are pure Java 8
  (`PushRelayProtocol`, `PushBackoff`); notification decryption/display is shared
  with UnifiedPush in `PushNotifications`. The shell generates per-Space P-256
  keys, decrypts RFC 8291 `aes128gcm` messages, shows body-free local
  notifications collapsed by `tag`, syncs subscriptions when Space session
  cookies rotate, marks 401/403/410 states for sign-in or reconnect instead of
  retrying forever, and cleans up subscriptions/channels before `forget()`. With
  no saved Space, the gear still opens Version and updates directly.
- **Downloads.** Server files download through Android's `DownloadManager`,
  carrying the Space's cookie, so a File lands in the system Downloads folder.
  Files the page generates in the browser (exported Interactive view HTML,
  CSV/JSON/text/Markdown downloads, and `.neha-bot` templates) cross the
  write-only `nehaExportDownload` channel to `MediaStore.Downloads` (API 29+)
  or the Downloads directory (API 26–28); older WebViews fall back to a
  `data:` link for files up to 1.4 MiB, as does a local Space's first canonical
  redirect. Images still save to `Pictures/Neha`.
- **Offline** uses the bundled error page: `error.html` offers Try again and
  Change Space. The shell has no copy of the record.
- **Shell updates** come from the official feeds. A non-debuggable Stable or
  Beta release build reads the Release manifest from [GitHub Releases](https://github.com/suraciii/neha/releases)
  or the configured Release CDN; a non-debuggable Nightly release build reads
  `NIGHTLY_FEED_URL + "/android-latest.json"` from the configured official
  Nightly feed. Both check five seconds after launch and then observe a 12-hour
  cooldown. A newer compatible version within the same track appears in a 44dp
  native banner above the Space and in the chooser's app settings. Nothing
  downloads until the User chooses Update. The shell streams the APK into its
  private cache, enforces the manifest size and 128 MiB ceiling, verifies
  SHA-256, and submits the file through `PackageInstaller`. Android owns the
  permission prompt and final installation confirmation. A cancelled
  confirmation keeps the verified APK for Install. Development builds, debug
  Nightly builds, and Nightly builds without `NEHA_NIGHTLY_FEED_URL` do not
  update automatically; a manual check reports unsupported updates (development
  builds still open Releases). Nightly builds reject Release manifests and
  never read Beta pointers or atom feeds. The Beta backend preference remains,
  but the chooser no longer shows a Beta switch.

  The **Version and updates** panel reports manual checks, failures, and
  unsupported builds in place instead of stacking native dialogs; native
  dialogs cover only downloads, verification, install permission, system
  confirmation, and their failures. The banner and panel use compact targets
  (`Neha #83` / `#83` for Nightly and `Neha v2026.12.4` / `v2026.12.4` for
  Release), switch to Install once the APK is cached, and route Nightly manual
  downloads to the installation guide's Release channels section.

  A release is a calendar version without leading zeros: Stable `YYYY.M.N`
  (`2026.12.0`, tag `v2026.12.0`) or Beta `YYYY.M.N-beta.K`
  (`2026.12.0-beta.1`). Its `versionCode` is
  `(YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P`, with `P` the Beta
  number and `99` for Stable (`2026.12.0` → `261200099`, `2026.12.0-beta.1` →
  `261200001`). A nightly build is `0.0.<N>-ci.g<sha7>` with its CI run number
  as the code, and a local build is `0.0.0-dev` with code `1`. Nightly
  `versionCode` values are much smaller than Release values, so Android cannot
  install a Nightly build over a Release build; uninstall the Release app
  first. Install a Release build over a signed Nightly build directly.

## Requirements

- Node 24 and pnpm 11.
- JDK 21. Gradle and the Android Gradle Plugin do not support a newer JDK yet.
  Set `JAVA_HOME` to it.
- Android SDK Platform 37 and Build-Tools 36.0.0. Set `ANDROID_HOME` to the SDK;
  a `local.properties` with `sdk.dir` also works.
- The Gradle wrapper downloads Gradle 9.8.2 on the first build.

## Commands

```bash
pnpm --dir apps/android install --frozen-lockfile
pnpm --dir apps/android run check        # Biome lint and format check for the chooser and its tests
pnpm --dir apps/android test             # chooser tests and JVM tests for address, saved-Space, and update rules
pnpm --dir apps/android run apk:debug    # app-debug.apk
pnpm --dir apps/android run apk:release  # signed when the signing variables are set
```

The `just` recipes wrap the same commands: `just android-deps`,
`just android-check` (Biome plus the chooser and JVM tests), and
`just android-apk`. `just ci` does not build the APK; packaging belongs to the
nightly workflow and local release builds.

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
defaults (`1` and `0.0.0-dev`). A release passes the CalVer version name
(`YYYY.M.N` or `YYYY.M.N-beta.K`, such as `2026.12.0-beta.1`) and its
formula-derived code (such as `261200001`); a nightly build passes
`0.0.<N>-ci.g<sha7>` and the CI run number as the code.
`NEHA_ANDROID_UPDATE_CHANNEL` selects `debug`, `nightly`, `beta`, or `stable`
and defaults to `debug` for a debug build and `stable` for a release build; the
release workflow passes `beta` for a Beta tag. The keystore belongs outside the
repository. Never commit it or its passwords. Keep a backup: an installed app
only updates over an APK signed with the same key. A release built without
these variables is unsigned and cannot be installed; a debug APK is installable
but is not a distributable release.

The nightly workflow reads four repository secrets: `ANDROID_KEYSTORE_BASE64`
(the keystore, base64-encoded), `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`,
and `ANDROID_KEY_PASSWORD`. Without them the workflow uploads a debug APK
instead of a release and skips the R2 Nightly feed publish. Signed release
Nightly builds publish `Neha-<version>-release.apk` and `android-latest.json`
to `/nightly/` on the official R2 feed when the repository has
`NEHA_NIGHTLY_FEED_URL` and the `NIGHTLY_R2_*` secrets. The workflow injects
`NEHA_NIGHTLY_FEED_URL` into the build as `BuildConfig.NIGHTLY_FEED_URL`; the
value must be an https URL with a path and without credentials, query,
fragment, quotes, or backslashes. When it is empty, a Nightly build fails closed
and does not update automatically.

Verify a signed APK with the SDK's tools:

```bash
"$ANDROID_HOME/build-tools/36.0.0/apksigner" verify --print-certs \
  android/app/build/outputs/apk/release/app-release.apk
"$ANDROID_HOME/build-tools/36.0.0/aapt2" dump badging \
  android/app/build/outputs/apk/release/app-release.apk
```

## Update channel

`NEHA_ANDROID_UPDATE_CHANNEL` selects a build's update behaviour and accepts
`debug`, `nightly`, `beta`, or `stable`; any other value fails the build. Debug
builds default to `debug` and release builds to `stable`. A non-debuggable
`stable` or `beta` build checks the Release feed, and a non-debuggable `nightly`
build checks the Nightly feed only when `NEHA_NIGHTLY_FEED_URL` is configured.
`debug` builds and unconfigured `nightly` builds fail closed; `debug` builds
open the official Releases page on a manual check.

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

- Built-in native push notifications for Hosted Spaces use the Push Relay their
  deployment advertises (`relay_url` in `GET /api/push`). Only when a deployment
  advertises none, and for Local loopback and Direct Spaces, the app falls back
  to a Custom Push Relay (for example a self-hosted `neha-relay` with `[push]`
  enabled) when one is configured; otherwise those Spaces need an installed
  UnifiedPush distributor (such as ntfy or NextPush) or the browser Home Screen
  path for Web Push. A self-hosted relay's mailbox
  is in memory and loses pending ciphertexts on restart. In real-time mode
  Android shows one low-importance ongoing notification; some OEM battery
  managers may still delay background delivery, and battery-saving mode trades
  immediacy for a ~15-minute WorkManager cadence without an ongoing
  notification.
- A shell update requires Android's package installer and the same signing key
  as the installed release. A signature mismatch cannot update in place; use
  the official Releases page.
- The voice call keep-alive holds the process up; it cannot stop Android or an
  OEM battery manager from throttling a background WebView, and a Direct Space
  still depends on its computer being awake. On Android 13+ without the
  notification permission the service runs but shows no notification, so there
  is no Hang up action; the page's own Hang up still works. A user who stops
  the service from the system's active-apps list keeps the conversation in the
  foreground, and the next resume asks for the service again.
- Downloads take the name the Space sends in `Content-Disposition` (a valid
  RFC 8187 `filename*` wins over `filename`), falling back to the URL's name
  when the header names no file.
- `data:` image downloads (PNG, JPEG, or WebP) save to `Pictures/Neha` in the
  system gallery so other apps' image pickers see them immediately. Non-image
  `data:` links and the export channel save only the allowlisted types up to
  2 MiB, with a sanitized name and the MIME type's own extension; a plain
  `blob:` navigation still has no URL for `DownloadManager` and is refused.
  Files in Chats are served over HTTPS and download normally.
- The file picker honours single and multiple selection, accepted file types,
  and camera capture. A Space page's camera or microphone request shows that
  Space's hostname and asks the User before Android's own permission prompt.
