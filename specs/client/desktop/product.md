# Desktop client

The desktop app wraps the [browser client](../product.md) in Electron, adding multi-Space switching, Local Space management, Local Computer pairing, Remote Access, native notifications, and shell updates. [design.md](design.md) states host trust boundaries, and [design-system.md](../design-system.md) states visual rules.

## Authority

Owned by client. Depends on [Client](../product.md), [Space](../../space/product.md), [Computer](../../computer/product.md), and [Notification](../../messaging/notification/product.md).

## Laws

1. A Space view or Control Plane origin MUST NOT silently pair this machine, read the saved Space list, read or change Remote Access, or receive shell update controls.
2. Each paired Space owns its own Local Computer credential, process, and sibling Workspace; starting, stopping, or removing one MUST NOT change another.
3. Closing the desktop app MUST NOT install a downloaded update; installation requires explicit User confirmation.
4. The desktop shell MUST NEVER create the Space Owner or silently sign in an Account.

## Launching and switching Spaces

- **Welcome & remote login**: With no saved Spaces, welcome MUST show **Welcome to Neha** with a rolling die and no file access instructions. When Control Plane has no Session, **Connect** signs in via the system browser (**Cancel** or Escape stops waiting keeping the address).
- **Invitation handoff**: An invitation link carries its invitation into that browser approval; one approval joins the Space and signs this computer in.
- **Invitation links**: An invitation page MAY hand this app an invitation through a `neha://join` link. The app MUST confirm the deployment before it redeems the link, then saves the Space it names and opens it; a link naming no Space does nothing.
- **Saved Spaces & sync**: Reopens the last Space keeping Sessions across switches; the chip counts waiting Bots elsewhere. **Spaces** syncs recorded Control Plane origins (pruning catalog departures, keeping address-added Spaces); removed Spaces stay hidden until re-added, and unreachable origins keep others usable.
- **Root, removal & title**: Multi-Space root opens without saving and refreshes catalogs on return; Local Space stays **This computer**. **Remove** stops its Local Computer, forgets pairing, and clears Space cookies without ending root Sessions or leaving the Space.
- **Title & archive**: Titles read `{label} — Neha`, or `({n}) {label} — Neha` while `n` Bots wait. Legacy alpha data with an auto-created Admin password archives rather than signing in silently.

## Local Space and Local Computer

- **Defaults & pairing**: Hosted Spaces start no Local Space or Local Computer; Local Space enables the fenced Local Computer by default (Chat stays usable on failure) with no Docker Supervisor. Hosted Spaces pair only after OS confirmation of origin and sibling Workspace, reporting connected after table, flag, and process succeed.
- **Stop & isolation invariants**:
  - Stopping a Local Computer MUST end its process and disconnect viewers/controller; stopping all MUST end every process.
  - Switching Spaces or finishing a driver install MUST NOT restart a stopped process during that session.
  - Local Computer controls open no floating window and add no screen border or privacy screen.
  - Space removal stops only its Local Computer and forgets its pairing; update installs stop every Local Computer first.

## Remote access

- **Config & safety**: Only trusted windows and menus configure Remote Access (off default), requiring a canonical non-loopback HTTPS origin and loopback port `1024–65535`. Settings probes the origin, bind failures MUST NOT pick a random port, and sleep prevention runs only while enabled.

## Native notifications, macOS menu bar, and Windows tray

- **Notifications**: Uses OS notifications instead of Web Push (no `@` notices or Active leases), honoring Mutes and omitting work content; clicking opens the Chat.
- **Close & quit**: Closing the window MUST hide it keeping Local Space and Local Computer running on macOS (13+, unless **Quit when window closes** is on) and Windows (tray restores). Explicit quit (`Cmd+Q` or **Quit Neha**) stops both before exit.
- **Status & locale**: macOS status item and Windows tray show highest Local Computer state (**Controlled remotely** > **Being watched remotely** > **Online** > **Offline**), Stop controls, and Remote Access actions. Menus, tray, and tooltips MUST follow the chosen language (OS fallback).

## Desktop shell updates

- **Feed & tracks**: Updates come only from official `suraciii/neha` GitHub Releases (`vYYYY.M.N` or `vYYYY.M.N-beta.K`) and MUST advance versions. Stable and Beta check silently 20s after launch and every 12h; Nightly and Unpackaged disable auto-checks and open Releases manually.
- **Gating & isolation**: Stable auto-downloads; Beta offers first advising `neha deployment backup`, **Not now** hides until newer arrives, and disabling Beta never downgrades. Only **Spaces** and saved-launcher footers host update controls (confirming Local shutdown); Space reloads MUST NOT cancel updates, and shell restarts MUST re-evaluate build identity.

## Gaps

- **Spaces** belongs to one computer: another device adds its Spaces again.
