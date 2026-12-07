# Use Neha on Android

Neha for Android is the browser client in an app shell. It connects to a Space
you already run or join, and the Space serves every page, so the client and its
record stay the Space's. The app holds no copy of the record.

## Install

The app is an APK, not a Play Store listing. Install the signed APK a
maintainer gives you, or download the `neha-android-apk` artifact from the
latest successful **Nightly installer** workflow run in the repository's
Actions. Android asks you to allow installs from that source the first time.
The artifact is a signed release when the repository holds the signing secrets,
and a debug preview otherwise.

The app needs Android 7.0 (API 24) or later with a current Android System
WebView. The repository builds it with Platform 36 and Build-Tools 36.0.0.

## Connect

On first launch, enter the Space's address. It takes the public `https://`
address, or a Space invitation link; open the invitation page and set the display
name and password it asks for. For a Space on your own machine, a loopback
`http://` address works while developing.

A later launch opens the Space you used last, signed in from the WebView's
cookie. Press the system Back action on the Space's first page: the Spaces
screen lists every Space saved on this device, marks the active one, and offers
Switch and Add another. Back there leaves the app.

Remove on that list signs this device out of the Space and forgets it locally.
It does not leave your Membership or delete the Space; use Leave Space in Your
Spaces to leave, or Delete Space as the Owner to end it. Back on the Add another
form or a Remove confirmation returns to the list first.

## What the app does

- A link outside the Space opens in your browser.
- A provider sign-in the Space starts opens in a Neha window and returns to the
  same Space; the window closes when the Space answers.
- A File in a Chat downloads to Android's Downloads folder.
- A Space that cannot be reached shows a retry screen; it holds no offline
  Messages.
- Safe areas, the on-screen keyboard, and the phone Back action behave as they
  do in the installed browser client: Back closes an open Chat or library
  first.
- The pages come from the Space, so updating the Space updates the app. A new
  APK is only needed when the shell itself changes.

## Notifications

The Android app does not receive notifications: Android's system WebView has no
Web Push, so Settings → Notifications states that this client cannot receive
them. Use the installed browser client on the Space's public origin, including
in a desktop browser, for notifications.

## Build it yourself

See [the Android shell's README](../apps/android/README.md) for the toolchain,
commands, signing variables, and the nightly build.
