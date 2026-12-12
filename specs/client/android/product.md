# Android client

The Android app wraps the [browser client](../product.md) in the Android system WebView, adding a Space chooser, QR scanning, Back integration, and verified APK updates. [design.md](design.md) states isolation boundaries, and [design-system.md](../design-system.md) states visual rules.

## Authority

Owned by client. Depends on [Client](../product.md) for workspace views and keeps no copy of the Session or Record.

## Laws

1. The shell keeps no copy of the Session or Record; Space views load directly from the Space's origin in the system WebView.
2. A Space view and provider sign-in window MUST receive no native interface or update control.
3. The app MUST NOT download an APK before explicit User confirmation or bypass the system installer.

## Spaces, QR scanning, and navigation

- **Entry & QR**: First launch accepts an `https://` Space address or invitation (loopback `http://` in development), keeping fragment secrets; later launches reopen the last Space. QR scanning requests camera permission on tap (refusal keeps typed entry) and opens Space, invitation, and `/connect` links identically.
- **Saved Spaces**: Remembers up to 20 hostname-unique Spaces in addition order because WebView shares cookies across ports and schemes; another origin on a saved hostname refuses. Switch and Remove require exact origin equality; **Remove** clears visible Space cookies without ending a shared Host Session or leaving the Space.
- **Back & limits**: System Back unwinds Space surfaces, then opens Spaces, closing chooser forms or confirmations before exit. External links use the system browser, Files use Android Downloads, unreachable Spaces retry without offline Records, provider sign-in closes on callback, and Web Push points to the browser client.

## Android shell updates

- **Feed & tracks**: Updates come only from official `suraciii/neha` GitHub Releases (`vYYYY.M.N` or `vYYYY.M.N-beta.K`) and MUST advance version name and code. Packaged Stable and Beta check silently 5 seconds after launch on a 12-hour cooldown; Nightly and debug disable auto-checks and open Releases manually.
- **Banner & chooser**: Compatible updates show one non-modal banner above WebView (**Not now** hides that version until newer arrives). The chooser offers manual check, cached install, and **Receive Beta previews** (disabling never downgrades).
- **Install & isolation**: One dialog downloads and hands verified APKs to the system installer, keeping verified APKs offline on cancel and reporting signature conflicts. Space reloads MUST NOT cancel updates, and shell restarts MUST re-evaluate build identity.
