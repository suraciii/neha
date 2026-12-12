# Android client

The Android app wraps the [browser client](../product.md) in the Android system WebView, adding a saved Space chooser, QR scanning, Back navigation integration, and verified APK updates. [design.md](design.md) states isolation and verification boundaries, and [design-system.md](../design-system.md) states visual rules.

## Authority

Owned by client. Depends on [Client](../product.md) for all workspace views and keeps no copy of the Session or Record.

## Laws

1. The shell keeps no copy of the Session or Record; Space views load directly from the Space's origin in the system WebView.
2. A Space view and provider sign-in window MUST receive no native interface or update control.
3. The app MUST NOT download an APK before explicit User confirmation or bypass the system installer.

## Spaces, QR scanning, and navigation

- **Entry & launch**: First launch requests an `https://` Space address or Space invitation link (loopback `http://` for development) and opens that route preserving its fragment secret. Later launches open the last active Space.
- **QR scanning**: The chooser offers **Scan QR code** beside the address field, requesting camera permission on tap for a full-screen QR scanner. Scanned Space addresses, invitations, and `/connect` links open identically to typed entry (keeping path, query, and fragment); refusing camera access leaves typed entry unchanged.
- **Saved Spaces**: Remembers up to 20 Spaces in addition order, allowing at most one entry per hostname because WebView cookies share across ports and schemes. Re-entering an exact saved origin activates it; a different origin on a saved hostname refuses rather than replacing it.
- **Switching & removal**: Switch and Remove require exact saved origin equality, showing one Space at a time while preserving WebView cookie Sessions (**Switch**, **Remove**, **Add another**). **Remove** forgets the entry, clears visible Space cookies, returns to the list if active, and never ends a shared Host Session, promises clearing other-path cookies, or leaves/deletes the Space.
- **System Back**: Back closes an open Chat or surface first, then on the Space's first view opens the Spaces list. On the Spaces list, Back closes an open **Add another** form or **Remove** confirmation before leaving the app.
- **External, files & limits**: External links open in the system browser, Message Files use Android Downloads, and unreachable Spaces show retry with no offline Record. Provider sign-in uses a cookie-sharing app window closing on callback; system WebView lacks Web Push, so Settings → Notifications points to the installed browser client.

## Android shell updates

Shell updates come only from official `suraciii/neha` GitHub Releases (`vYYYY.M.N` Stable or `vYYYY.M.N-beta.K` Beta). An update MUST advance both version name and version code; older releases stay silent.

| Build | Automatic checks | Manual check |
| --- | --- | --- |
| Packaged Stable | Enabled | Checks the track chosen by the Beta switch |
| Packaged Beta | Enabled | Checks the track chosen by the Beta switch |
| Nightly (`0.0.<N>-ci.g<sha7>`) | Disabled | Reports a test build and opens Releases |
| Development or debug (`0.0.0-dev`) | Disabled | Reports a development build and opens Releases |

- **Check schedule**: Packaged Stable and Beta builds check silently 5 seconds after launch on a 12-hour cooldown without modals or focus steals. Manual checks report **Up to date**, an available update, or a failure with **Retry**.
- **Update banner**: Compatible updates show one native row above the Space WebView (`Neha vX.Y.Z`, download size, **Update**, **Not now**) without covering Space controls. **Not now** hides that version's banner until a newer release arrives.
- **Chooser footer & Beta switch**: Shows installed version, **Check for updates** (**Update to vX.Y.Z** when available, **Install vX.Y.Z** for a verified cached APK), and **Receive Beta previews**. Beta starts on and Stable starts off; disabling keeps the installed app until the next Stable release.
- **Download, install & conflicts**: Both entry points open one native dialog for download progress (**Cancel**), install permission, and recovery (**Retry**), handing verified downloads to the system installer. Canceling installation keeps the verified APK installable offline; signature conflicts state that the official build cannot replace this build and offer Releases.
- **Reload isolation**: Reloading a Space view MUST NOT cancel an APK download or installation. A shell restart MUST reload the Space view and re-evaluate its build identity.
