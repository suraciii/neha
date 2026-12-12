# Desktop client

The desktop app wraps the [browser client](../product.md) in an Electron shell, adding multi-Space switching, Local Space management, Local Computer pairing, Remote Access, native notifications, and shell updates. [design.md](design.md) states host trust boundaries, and [design-system.md](../design-system.md) states visual rules.

## Authority

Owned by client. Depends on [Client](../product.md) for workspace views, [Space](../../space/product.md) for Local and Hosted Spaces, [Computer](../../computer/product.md) for Local Computers, and [Notification](../../messaging/notification/product.md) for alert semantics.

## Laws

1. A Space view or Control Plane origin MUST NOT silently pair this machine, read the saved Space list, read or change Remote Access, or receive shell update controls.
2. Each paired Space owns its own Local Computer credential, process, and sibling Workspace; starting, stopping, or removing one MUST NOT change another.
3. Closing the desktop app MUST NOT install a downloaded update; installation requires explicit User confirmation.
4. The desktop shell MUST NEVER create the Space Owner or silently sign in an Account.

## Launching and switching Spaces

- **First-time welcome**: With no saved Spaces, the launcher MUST show **Welcome to Neha** with a rolling Neha die and MUST omit file access instructions. **Start on this computer** MUST start the Local Space and open setup or sign-in.
- **Connect remotely**: **Connect to Neha remotely** MUST show and focus **Invitation link or Space address**. **Connect** opens the link or address as **Add a Space** does, and **Back** or Escape returns to welcome.
- **Browser sign-in**: When the Control Plane has no Session for this computer, **Connect** signs in through the system browser, because a Space view cannot finish a provider's cross-origin redirect. The address form stays on screen while the browser waits; **Cancel** or Escape stops waiting and keeps the address.
- **Invitation handoff**: An invitation link carries its invitation into that browser approval. One approval joins the Space and signs this computer in.
- **Saved launch & switching**: With saved Spaces, the app reopens the last Space, showing one at a time while keeping Sessions across switches. The launcher shows saved Spaces, inline **Add a Space**, and a **Remote access** row once a Local Space exists (otherwise only via menu).
- **Space chip & list**: The chip names the active Space and counts Bots waiting in other Spaces; choosing it opens **Spaces**. **Spaces** lists saved Spaces (label, host, waiting count or offline state) in addition order, separating **On this computer** from **Hosted Spaces** when both exist.
- **Catalog sync**: Opening **Spaces** queries recorded Control Plane origins, appending missing active Spaces and pruning catalog-added departures. Address-added Spaces stay, removed Spaces stay hidden until re-added via **Add a Space**, and unreachable roots or Spaces keep other Spaces usable.
- **Multi-Space root**: Root opens in its own view sharing the root Host Session without creating a saved Space entry; SingleOrigin uses no root view. Returning from root refreshes the Account catalog and both lists without replacing the last Space.

| Item | Where it appears | What it does |
| --- | --- | --- |
| Space row | **Your Spaces** and **Spaces** | Opens that Space; **Spaces** marks the active Space |
| **Sync deployments** | **Spaces** | Re-queries recorded Control Plane origins and reports whether the list changed |
| **Rename** | **Spaces** | Sets this computer's local label without changing the Space Record |
| **Remove** | **Spaces** | Confirms **Remove from this app**, stops its Local Computer, forgets pairing, and clears credentials and Space cookies |
| **Add a Space** | **Your Spaces** and **Spaces** | Accepts `https://`, Space invitation links, or dev loopback `http://`; root invitations open in **Your Spaces** |
| **This computer** | **Spaces** (when no Local Space exists) | Starts a Local Deployment and opens setup or sign-in |

- **Labels & removal**: Synced Spaces show their catalog name (host fallback; clearing custom labels restores it); Local Space stays fixed at **This computer** without Rename or Remove. **Remove** keeps a multi-Space root Host Session and never leaves or deletes the Space.
- **Title & legacy archive**: Window title reads `{label} — Neha`, or `({n}) {label} — Neha` while `n` Bots wait. Older alpha data with an auto-created Admin password archives rather than signing in silently.

## Local Space and Local Computer

- **Local & Hosted defaults**: Opening a Hosted Space starts no Local Space or Local Computer. Starting the bundled Local Space enables this computer's fenced Local Computer by default (starting after Local Space sign-in; Chat stays usable if it fails).
- **No bundled Docker Supervisor**: On macOS and Windows, Local Spaces start no in-process Hosted Computer, so the fenced Local Computer runs commands and files. The desktop app does not bundle or start a Docker Supervisor; isolated worker-backed Hosted Computers belong to server Hosted Spaces.
- **Multi-Space pairing & commit**: One machine MAY serve several Spaces concurrently; Hosted Spaces pair via Settings or the native **Local Computer** menu after OS confirmation of origin and Workspace. Connected reports only after pairing table, saved Space flag, and process succeed, rolling back to retryable on failure.
- **Workspaces**: Local Space uses `<userData>/workspace`, while Hosted Spaces use sibling `<userData>/workspaces/<slug>` roots (never nested or shared).
- **Native Local Computer menu**: Shows active state (**Offline**, **Online**, **Being watched remotely**, **Controlled remotely**) with **Connect this computer…**, **Start for `<Space>`**, or **Stop for `<Space>`**. With multiple Spaces running, it adds per-Space Stop and **Stop All Local Computers**.
- **Stop & isolation invariants**:
  - **Stop for `<Space>`** MUST end that process and disconnect its viewers and controller; **Stop All Local Computers** MUST end every process.
  - Switching Spaces or finishing a driver install MUST NOT restart a stopped process during that app session.
  - Local Computer controls open no floating window and add no screen border or privacy black screen.
  - Removing a Space stops its Local Computer and forgets only its pairing; an update install stops every Local Computer before restarting.

## Remote access

- **Trusted configuration**: Only desktop trusted windows configure Remote Access for the Local Space; Space pages neither read nor change it. Remote Access is off by default and requires a canonical external HTTPS origin (non-loopback) and a loopback port from 1024 to 65535.
- **Probe & bind safety**: Settings tests the external origin, reporting latency or cause (invalid address, certificate, proxy dropping `Host`, timeout, unreachable). A bind failure reports the port in use and asks for another; the app MUST NOT fall back to a random port.
- **Menu & awake control**: Menu shows `Remote Access: Off` (**Remote Access Settings…**), or `On (127.0.0.1:<port>)` with **Connect Phone…** (when Local Space exists), settings, and **Turn Off Remote Access**. **Connect Phone** opens Account QR, and the app prevents system sleep while kept on.

## Native notifications, macOS menu bar, and Windows tray

- **Native notifications**: Desktop uses OS native notifications instead of Web Push (no browser push permission) and omits `@` notices and Active leases. Unfocused Space views report completion, failure, and waiting after Bot, Group, Board, and Space Mutes, naming Bot and event only; clicking focuses and opens the Chat.
- **macOS menus (macOS 13+)**: Menu bar holds **Neha**, **Spaces**, **Local Computer**, **Remote Access**, **Edit**, and **Window**. **Neha** holds standard commands, version, **Check for updates**, **Quit when window closes** (off default, persists), and **Open Logs Folder**.
- **macOS close behavior**: Closing the window MUST hide it keeping Local Space and Local Computer running (Dock or status item restores), unless **Quit when window closes** is on.
- **macOS status item**: Shows highest state (**Controlled remotely** > **Being watched remotely** > **Online (N Spaces)** > **Offline**) and names any Space running an Action. Offers **Open Neha**, active Local Computer Stop actions, and **Quit Neha** (`Cmd+Q` stops both before exit).
- **Windows tray**: Keeps a tray icon while running; closing the window MUST hide it keeping Local Space and Local Computer running (tray restores). Tray menu offers **Open Neha**, active Local Computer state and stops, a **Remote Access** submenu (when Local Space exists or on), and **Quit Neha** (stopping both before exit).
- **Native language**: Native menus, tray menu, and tray tooltip MUST follow the User's chosen interface language, falling back to the OS language when unset.

## Desktop shell updates

Shell updates come only from official `suraciii/neha` GitHub Releases (`vYYYY.M.N` Stable or `vYYYY.M.N-beta.K` Beta). The shell MUST update only to a newer version; older releases stay silent.

| Build | Automatic checks | Manual check |
| --- | --- | --- |
| Packaged Stable | Enabled | Checks the track chosen by the Beta switch |
| Packaged Beta | Enabled | Checks the track chosen by the Beta switch |
| Nightly (`0.0.<N>-ci.g<sha7>`) | Disabled | Reports a test build and opens Releases |
| Unpackaged (`0.0.0`) | Disabled | Reports a development build and opens Releases |

- **Schedule & Beta gating**: Packaged Stable and Beta builds check silently 20 seconds after launch and every 12 hours, auto-downloading Stable releases in background. Beta releases offer first and download only on **Download vX** or **Download Update to vX**; silent checks stay non-modal while manual checks report status or **Retry**.
- **Update menu**: While an undismissed update is ready or Beta is offered, **Update available** offers **Restart to update** (or **Download Update to vX**), **Release notes**, and **Not now**. **Not now** hides reminders until a newer version arrives.
- **Trusted footers & Beta switch**: Only **Spaces** and the launcher's saved Space list (not first-time welcome) show version, **Check for updates**, progress/actions, and **Receive Beta previews**. Beta packages start with the switch on and Stable off; turning it off never downgrades.
- **Pre-install & reload isolation**: Beta advises `neha deployment backup`; active Local Space or Local Computer confirms both will stop and remote sessions will disconnect. Reloading a Space view MUST NOT cancel a shell download or install, and a shell restart MUST reload the Space view and re-evaluate its build identity.

## Gaps

- **Spaces** belongs to one computer: another device adds its Spaces again.
