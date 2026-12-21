# Use Neha on Android

Neha for Android is the browser client in an app shell. It connects to a Space
you already run or join, and the Space serves every page, so the client and its
record stay the Space's. The app holds no copy of the record.

## Install

The app is an APK, not a Play Store listing. Install the signed APK from a
release in the repository's [GitHub Releases](https://github.com/suraciii/neha/releases).
A Stable release publishes `Neha-<version>-release.apk`; the first preview is a
Beta, so download the Beta release until the first Stable is published. The
same release publishes `android-latest.json`, the manifest the in-app updater
reads: the version, the Android `versionCode`, the minimum SDK, the APK name,
its size, and its SHA-256 digest. Alternatively, download the
`neha-android-apk` artifact from the latest successful **Nightly installer**
workflow run in Actions. Android asks you to allow installs from that source
the first time. A nightly artifact is a signed release when the repository
holds the signing secrets, and a debug preview otherwise.

The app needs Android 8.0 (API 26) or later with a current Android System
WebView. The repository builds it with Platform 37 and Build-Tools 36.0.0.

## Connect

On first launch, enter the Space's address. It takes the public `https://`
address, or a Space invitation link; open the invitation page and set the
username and password it asks for. For a Space on your own machine, a loopback
`http://` address works while developing.

A later launch opens the Space you used last, signed in from the WebView's
cookie. Press the system Back action on the Space's first page: the Spaces
screen lists every Space saved on this device, marks the active one, and offers
Switch and Add another. Back there leaves the app.

Remove on that list signs this device out of the Space and forgets it locally.
It does not leave your Membership or delete the Space; use Leave Space in Your
Spaces to leave, or Delete Space as the Owner to end it. Back on the Add another
form or a Remove confirmation returns to the list first.

## Connect with a QR code

An Android browser can connect without typing the Space's address. Scan the QR
code that **Account & security** → **Connect phone** shows—in the Console on a
Hosted Deployment, or under Settings → Personal on a Local Deployment—or open
the external `https://` address and choose **Request a connection to this
device**. The page shows an eight-character code; approve it on the computer.

The Neha Android app scans that code for you. Open the app, choose **Scan QR
code** beside the address field, and allow the camera the first time. The app
opens the Space's connect page, where the same approval signs the phone in. If
camera access is refused, type the address instead; manual entry keeps working.

## What the app does

- A link outside the Space opens in your browser.
- External OIDC identity provider sign-in opens in Chrome Custom Tabs using the
  deployment's `/api/host/connect` handoff and returns to the app automatically
  through `neha://auth-done`; MCP sign-in stays in an in-app bridge-free window.
- Deep links (`neha://join`, `neha://open`, `neha://auth-done`) and plain-text
  `https://` Space or invitation links shared from other apps open in Neha,
  confirming unknown origins or join codes in a native dialog before saving or
  redeeming.
- A File in a Chat downloads to Android's Downloads folder.
- A Space that cannot be reached shows a retry screen; it holds no offline
  Messages.
- Safe areas, the on-screen keyboard, and the phone Back action behave as they
  do in the installed browser client: Back closes an open Chat or library
  first.
- The pages come from the Space. A Space update and a Neha shell update are
  separate; reloading a Space does not install a new APK.

## Updates

A Stable release checks for a Neha shell update five seconds after launch and
then at most once every 12 hours. The check reads the official GitHub release
manifest; it does not download an APK. When a newer compatible version exists,
a one-line banner above the Space names its version, such as
`Neha v2026.12.1`, and offers Update and Not now. Not now hides that version's
banner. The Spaces screen also has a quiet Update control.

Release builds can also receive Beta previews. The Spaces screen has a
**Receive Beta previews** switch: a Beta build starts with it on and a Stable
build starts with it off. While it is on, the shell reads the releases feed and
offers the greatest published version, Beta or Stable. While it is off, it
reads only the Stable `latest` manifest, and a missing first Stable release
means no update. Turning the switch off never downgrades the app: the next
Stable release brings it back to the Stable track.

A release version maps to Android's `versionCode` as
`(YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P`, where `P` is `1`
through `98` for `beta.1` through `beta.98` and `99` for Stable. For example,
`2026.12.0-beta.1` is `261_200_001` and `2026.12.0` is `261_200_099`. The single
package `ai.neha.android` and one release key let a Beta install over an
earlier Beta and the Stable release install over its Betas without uninstalling.

Update downloads the APK into the app's private cache and verifies its size and
SHA-256 digest. Android then asks you to allow installs from Neha when required
and shows its own installation confirmation. Cancelling Android's confirmation
keeps the verified APK, so Install does not download it again. Saved Spaces and
the sign-in cookie remain in the app.

Development and nightly builds do not update themselves. A manual check opens
the official Releases page instead. Release notes and the downloadable APK are
on that page. A release uses a calendar version such as `2026.12.0` or
`2026.12.0-beta.1`; a nightly build is `0.0.<N>-ci.g<sha7>` and a local
development build is `0.0.0-dev`.

## Notifications

Android's system WebView has no browser Web Push, so the Android shell supports
native push notifications via **UnifiedPush** (for example with ntfy or
NextPush). When one or more UnifiedPush distributors are installed on the
device, the Spaces screen shows a **Notifications (UnifiedPush)** section at the
bottom where you can pick a distributor and enable notifications per Space. When
no distributor is installed, the section stays hidden.

Each Space gets its own P-256 encryption keypair and authenticates incoming
messages with RFC 8291 `aes128gcm` decryption before showing a body-free local
notification. Removing a Space unregisters its subscription before signing out.
Server-side Space, Bot, Group, and Board mute settings apply automatically. If
you do not use UnifiedPush, you can also install the browser client on the
Space's public HTTPS origin for Web Push.

## Build it yourself

See [the Android shell's README](../apps/android/README.md) for the toolchain,
commands, signing variables, and the nightly build.
