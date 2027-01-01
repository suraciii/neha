# Use Neha on Android

[English](android.md) | [简体中文](zh-CN/android.md)

Neha for Android is the browser client in an app shell. It connects to a Space
you already run or join, and the Space serves every page, so the client and its
record stay the Space's. The app holds no copy of the record.

![Neha on mobile showing an interactive shopping Card and a one-tap email reply Card](assets/mobile-cards.webp)

![Neha on mobile showing the Bot roster and a Q2 Plan Board](assets/mobile-workspace.webp)

## Install

The app is an APK, not a Play Store listing. In a browser, open **Get the app**
in a Space's account menu and choose the Android app; on a computer, the same
dialog shows a QR code to scan with the phone. The Deployment serves the
installer itself when an Operator configured one, and the official release
otherwise. You can also install the signed APK directly from a release in the
repository's [GitHub Releases](https://github.com/suraciii/neha/releases)
(`Neha-<version>-release.apk`). The same release publishes `android-latest.json`,
the manifest the in-app updater reads: the version, the Android `versionCode`,
the minimum SDK, the APK name, its size, and its SHA-256 digest. Signed Nightly
builds publish `Neha-<version>-release.apk` and `android-latest.json` to the
official Nightly feed at `https://dl.neha.bot/nightly/`. The `neha-android-apk`
artifact on the latest successful **Nightly** workflow run in Actions remains
available for manual download. Android asks you to allow installs from that
source the first time. A Nightly build is a signed release when the repository
holds the signing secrets, and a debug build otherwise; only signed Nightly
builds update automatically.

The app needs Android 8.0 (API 26) or later with a current Android System
WebView. The repository builds it with Platform 37 and Build-Tools 36.0.0.

## Connect

On first launch, tap **Scan QR code** to scan the code on your computer. If you have an address
or invitation instead, choose **Enter address or invitation link**, paste it,
and tap **Continue**. An invitation opens the Space's join page. Use `https://`
for a public address. Loopback `http://` works for local development.

A later launch opens the Space you used last, signed in from the WebView's
cookie. Press the system Back action on the Space's first page: the Spaces
screen lists every Space saved on this device and marks the active one. Tap a
Space to open it or choose **Add a Space** to connect another. Back from the
list leaves the app.

In a multi-Space Subdomain deployment, the root address—the domain without a
Space's subdomain, such as `https://neha.example.com`—is the Account's entry
point rather than a Space. Pasting it opens that deployment's Console inside the
app and saves nothing: sign in, then choose **Open** beside a Space in Your
Spaces, and the app opens that Space instead of handing it to the browser.

Open the menu beside a Space, choose **Remove this Space** and confirm **Remove**.
This forgets the Space locally and signs this device out when a hosted Space
answers. For a direct Space it removes the saved
pairing, but the computer keeps this device listed until you remove it there.
Neither action leaves your Membership or deletes the Space; use Leave Space in
Your Spaces to leave, or Delete Space as the Owner to end it.

## Connect with a QR code

An Android browser can connect without typing the Space's address. Scan the QR
code that **Account & security** → **Connect phone** shows—in the Console on a
Hosted Deployment, or under **Settings → Account & security** on a Local
Deployment (**Settings → Devices & security** in a personal Local Space)—or
open the external `https://` address and choose **Request a connection to this
device**. The page shows an eight-character code; approve it on the computer.

In the Neha Android app, start the scanner on the connection screen and allow
camera access when prompted. Approve the connection on your computer. The
link below the two connection options shows where to find the QR code. If
you prefer not to use the camera, you can still enter an address.

## Connect directly to a computer

On the computer, open **Remote access settings…** in the desktop app, keep
**Direct access** on, and choose **Connect a device** while the Local Space is
running. Scan the displayed code with Neha on your phone. The app asks for
confirmation before it pairs. A code that begins with `neha-connect/1:`
connects over the local network without a public address or a server you have
to run.

When the computer also has a web address, its code can be a mixed link such as
`https://home.example.com/connect?pair=…#p2p=…`. Neha reads the fragment and uses
the direct connection; a phone browser ignores the fragment and opens the web
connection page. The address form accepts the same mixed link when you paste it.
Android uses the relay credential carried in the connect code (`signed_ticket`
relays carry a short-lived bootstrap ticket, and a completed pair receives a
30-day grant). The app renews that grant online: when fewer than ten days
remain on the saved grant, it asks the computer over its direct connection,
saves a new 30-day grant, and switches to it in place. A failed renewal does
not interrupt the open Space; the app tries again the next time it connects.
Use a `signed_ticket` relay for direct access away from home; static-`token`
relays have no grant to renew.

A direct Space is saved under its own name and reconnects when you open it. The
Space page still runs in the plain, bridge-free WebView: it never receives the
app's native plugin. The temporary local connection uses a fresh gate cookie that
is visible only to the native shell and is not given to page scripts.

## Background and notifications

A direct connection runs only while the app is in the foreground. Leaving the
app for less than 20 seconds keeps it connected; after 20 seconds in the
background the app stops the connection and releases its socket. Returning to the
Space reconnects automatically. The app never keeps the direct peer connection
alive in the background.

A live voice conversation is the exception: while it is open, the app keeps the
Space WebView and a direct Space's connection running through a microphone
foreground service (`VoiceCallService`), so the call and its microphone survive
switching apps or locking the screen. The service shows a quiet ongoing
notification with a **Hang up** action; the action hangs up silently, ending the
call through the same close path as the in-app **Hang up** without opening the
main window or asking you to unlock the phone. The page receives only a
write-only, origin-limited voice signal channel and no native file, system, or
token capability. Android starts the service only while the app is in the
foreground and the microphone permission is granted; if Android refuses the
foreground service (for example a background-start restriction or a denied
microphone permission), the call stays in the foreground and background
continuation is not guaranteed. On Android 13 and later, the call notification
and its **Hang up** action need notification permission, and starting a call
does not ask for it; without the permission the service still keeps the call
alive but the notification and its action stay hidden, and the in-app **Hang
up** still ends the call. Allow notifications for Neha in Android's app
settings, or turn on notifications for a Space under **App settings →
Notifications** (the app asks for notification permission only when you enable
notifications for a Space). Ending the call, navigating to another page, or
leaving the Space stops the service.

Notifications are separate from that connection. When built-in notifications are
enabled and **Real-time notifications** is on, the app runs one foreground
service with a quiet ongoing notification so a Hosted Space can deliver messages
while Neha is in the background. Turning real-time notifications off removes the
ongoing notification and checks for messages about every 15 minutes through
WorkManager instead. With a custom Push Relay configured, a Direct Space can
receive background notifications over the relay without keeping the P2P
connection open; tapping a notification opens the Space and reconnects in the
foreground as usual. Android may also delay background work when battery
optimization is on for Neha; the Notifications panel shows that state and offers
a shortcut to the system battery settings.

Notification delivery converges on two transports behind one panel. For Hosted
Spaces, the Android app creates a per-Space capability channel on the
deployment's built-in Push Relay (the relay a Hosted deployment advertises as
`relay_url` in `GET /api/push`) and multiplexes all Spaces that share one relay
over one encrypted SSE stream. This needs no third-party app. If a UnifiedPush
distributor such as ntfy or NextPush is installed, it is listed alongside
**Built-in notifications (recommended)** and you can switch methods for a Space
by turning its notifications off and on. Local loopback and Direct Spaces need
either a **Custom Push Relay** (enter the relay address and invite token under
**App settings → Notifications → Custom Push Relay**; a Local Space started with
`NEHA_PUSH_RELAY_URL` also advertises that relay URL) or UnifiedPush/browser
Web Push. Enabling a transport for a direct Space may open a short foreground
connection to read the Space's push settings and register it; the app stops that
connection when the operation ends, and background notifications then use the
relay or distributor instead of the P2P connection. If a UnifiedPush distributor
answers after the connection has stopped, Neha keeps the endpoint and finishes
the subscription the next time you open that direct Space. Tapping a
notification from either transport starts or wakes Neha and opens that Space,
reconnecting a direct Space in the foreground.

## What the app does

- A link outside the Space opens in your browser.
- External OIDC identity provider sign-in opens in Chrome Custom Tabs using the
  deployment's `/api/host/connect` handoff and returns to the app automatically
  through `neha://auth-done`; MCP plugin sign-in hands its ticketed bind link
  to Chrome Custom Tabs (falling back to the system browser) and returns
  through the same deep link, while account linking stays in an in-app
  bridge-free window.
- Deep links (`neha://join`, `neha://open`, `neha://auth-done`) and plain-text
  `https://` Space or invitation links shared from other apps open in Neha,
  confirming unknown origins or join codes in a native dialog before saving or
  redeeming. A multi-Space Subdomain deployment's root—the domain without a
  Space's subdomain—needs no confirmation because it saves nothing: it opens
  that deployment's Console or the root page it names, such as device approval
  or a password reset.
- A File in a Chat downloads to Android's Downloads folder. Files from a direct
  Space stream through its temporary local connection with the gate cookie and
  never go through the system DownloadManager; ordinary HTTPS downloads keep
  their existing behavior. Keep Neha open while a direct download is running,
  because the 20-second background recycle can interrupt a transfer that has not
  finished.
- A Space that cannot be reached shows a retry screen; it holds no offline
  Messages.
- Safe areas, the on-screen keyboard, and the phone Back action behave as they
  do in the installed browser client: Back closes an open Chat or library
  first. On a current Android System WebView the Space page extends behind the
  status bar while its controls stay inside the safe area; an older WebView
  keeps the native top inset.
- The pages come from the Space. A Space update and a Neha shell update are
  separate; reloading a Space does not install a new APK.

## Updates

A Release build checks for a Neha shell update five seconds after launch and
then at most once every 12 hours. The check reads the official Release manifest
`android-latest.json`; it does not download an APK. When a newer compatible
version exists, a 44dp banner above the Space names its version and size, such
as `Neha v2026.12.4 · 38.4 MB`, and offers Update and a `×` button whose
accessible name is Not now. Not now hides that version's banner. Tap the gear
on the connection screen or the Spaces list to check manually. It opens
**Version and updates** directly unless you can also configure notifications
(you have a saved Space). In that case, choose **Version and updates** from the
app settings menu.

A signed Nightly build checks the official Nightly feed at
`https://dl.neha.bot/nightly/android-latest.json` on the same schedule and shows
updates in the same banner and **Version and updates** panel. The banner names
the target as `Neha #83 · 38.4 MB`; once downloaded it changes to `✓ Neha #83`
with an Install action and no size. Nightly offers only a newer Nightly run
(`0.0.<N>-ci.g<sha7>`) and never offers a Release build or switches tracks
automatically. Nightly builds follow only the Nightly feed and do not read Beta
update channels, and the app has no Beta switch. Only a signed release Nightly
build with `NEHA_NIGHTLY_FEED_URL` configured updates automatically. Debug
Nightly builds, unsigned Nightly builds, and Nightly builds without the feed do
not update automatically; the panel replaces Check for updates with a Download
manually link and states Auto-update unavailable.

**Version and updates** merges the app identity and title, showing the full
version and a close button. Release builds carry no badge. A Nightly build shows
one neutral `Nightly ⓘ` badge; tapping it expands an explanation and a Download
Release link in place, and tapping it again or pressing system Back collapses
it. A development build shows a static Dev badge. The panel has one primary
action slot: Check for updates, a disabled Checking spinner, Up to date with a
refresh button, Update to the target version with its download size, Install
with the downloaded tray check, or Download manually for unsupported builds.
Checks, failures, incompatible devices, and unsupported builds are reported in
place inside the panel rather than in a native dialog; only downloads,
verification, install permission, system confirmation, and their failures use
the native dialog. Failed checks and transactions show one of eight specific
reasons: check, Android version, download, verification, storage, signature
conflict, install permission, or installation. Supported builds keep one
secondary link: Release notes (the candidate tag or the Releases list) for
Release builds and View changes (`commits/main`) for Nightly builds. Unsupported
builds hide it. Nightly manual downloads and failure links open the installation
guide's Release channels section; development builds open the Releases list.
The app settings row shows the compact value `v2026.12.3`, `Nightly #82`, or
`Dev`, or an orange dot with the accessible Update available label when a newer
build exists.

A release version maps to Android's `versionCode` as
`(YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + 99`. For example,
`2026.12.0` is `261_200_099`. A Nightly version `0.0.<N>-ci.g<sha7>` uses the CI
run number `N` as its `versionCode`, which is far smaller than a Release
`versionCode`. Android does not allow a downgrade install, so moving from a
Release build to a Nightly build requires uninstalling the Release app first.
Uninstalling removes the saved Spaces and sign-in state from the app, so connect
them again after installing the Nightly build. Moving from a signed Nightly
build back to a Release build needs no uninstall: install the signed Release APK
directly because its `versionCode` is larger and Android accepts the update in
place.

Update downloads the APK into the app's private cache and verifies its size and
SHA-256 digest. Android then asks you to allow installs from Neha when required
and shows its own installation confirmation. Cancelling Android's confirmation
keeps the verified APK, so the banner and the panel switch to Install and do not
download it again. Saved Spaces and the sign-in cookie remain in the app.

Development builds do not update themselves; their Download manually link opens
the official Releases page, where release notes and the downloadable APK live. A
Release uses a calendar version such as `2026.12.0`; a Nightly build is
`0.0.<N>-ci.g<sha7>`, and a local development build is `0.0.0-dev`.

## Notifications

Android's system WebView has no browser Web Push, so the Android shell delivers
native notifications itself. Open app settings from the Spaces list and choose
**Notifications**. For a saved Hosted HTTPS Space, **Built-in notifications
(recommended)** is available with no extra app: choose **Notification method**
and turn the Space on. When one or more UnifiedPush distributors (such as ntfy
or NextPush) are installed, they appear in the same **Notification method**
picker alongside built-in notifications, and you can enable any Space with
whichever method is selected. Turning a Space off cleans up both its built-in
subscription/channel and any UnifiedPush registration.

**Real-time notifications** (on by default) keeps a quiet, minimum-importance
ongoing notification while the app maintains the encrypted relay stream and
reconnects automatically when the phone changes networks. Turning it off uses
battery-saving mode: no ongoing notification, and the app polls and acknowledges
messages about every 15 minutes through WorkManager. Built-in notifications for
a Hosted Space use the relay its deployment advertises; when a Hosted deployment
advertises none, and for Local and Direct Spaces, the **Custom Push Relay** you
configure in the same panel is used (for example a self-hosted `neha-relay` with
`[push]` enabled). Without any configured relay, the panel still explains the
UnifiedPush and browser Home Screen paths. A first-run screen with no saved
Space keeps opening **Version and updates** directly from the gear.

Each Space gets its own P-256 encryption keypair and authenticates incoming
messages with RFC 8291 `aes128gcm` decryption before showing a body-free local
notification. Built-in relay channels are deleted and Space subscriptions are
removed when you turn a Space off, remove it, or sign out; a rejected session
(401/403) or an expired channel (410) is reported as **Sign in again** or
**Reconnect needed** instead of retrying forever. Removing a Space tries to
unregister subscriptions before signing out. Server-side Space, Bot, Group, and
Board mute settings apply automatically. You can also install the browser client
on the Space's public HTTPS origin for Web Push.

## Build it yourself

See [the Android shell's README](../apps/android/README.md) for the toolchain,
commands, signing variables, and the nightly build.

A direct-capable APK additionally needs Rust with the `aarch64-linux-android` and
`x86_64-linux-android` targets, `cargo-ndk` 4.x, and Android NDK
`28.2.13676358`. From the repository root:

```bash
export ANDROID_HOME=/path/to/android-sdk
export ANDROID_NDK_HOME=/path/to/android-sdk/ndk/28.2.13676358
export CARGO_TARGET_DIR=/path/outside/the/repository/target-android
just android-ffi     # build and package libneha_p2p_ffi.so for both ABIs
just android-check   # chooser, Biome, and JVM tests; no native build required
just android-apk     # depends on android-ffi
```

`just android-ffi` fails if the stripped arm64 library exceeds 10 MB. Debug
APKs package both `arm64-v8a` (phones) and `x86_64` (emulators), while release
APKs package `arm64-v8a` only. The SDK-free `python3 scripts/check_android.py`
check compiles the shell's pure Java classes and runs their JUnit suites
without Gradle or the native library.
