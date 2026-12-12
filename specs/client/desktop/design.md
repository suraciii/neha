# Desktop client

[product.md](product.md) states what the desktop shell shows. This document states host trust boundaries, IPC allowlists, pairing storage, Remote Access spawning, and updater guarantees.

## Authority

Owned by client. The Electron host wraps [Client](../design.md) and interacts with [Space](../../space/design.md) and [Computer](../../computer/design.md). Release versioning, packaging, and asset requirements live in [release.md](../../../eng/release.md).

## Laws

1. Only `neha://ui` views (`desktop.html` and `spaces.html`) are trusted and MAY access the saved Space list, launcher bridge, Remote Access configuration, or updater IPC.
2. A Space view MUST run sandboxed with no Node integration and MUST NOT navigate outside its origin except through explicit allowlisted transitions.
3. The main process MUST NEVER expose pairing tokens, polling secrets, or `HttpOnly` session cookies to any renderer.
4. Only the bundled CLI MAY write `<userData>/computer/computer.json`, under a file lock with atomic `0600` replacement.

## Trusted pages and IPC allowlist

A private `neha://ui` protocol serves `desktop.html` and `spaces.html` from the built client directory with no remote content; only those two views are trusted. The launcher's `nehaDesktop` bridge exposes only these ten members (root views receive none; Space views receive only `setLocale` alongside their own bridge):

| Member | Contract |
| --- | --- |
| `chooseLocal(useLocalComputer)` | Starts Local Space; enables fenced Local Computer by default unless `false` is passed |
| `connectRemote(url)` | Adds the Space at `url` to the saved list and opens it; when the Control Plane has no Session for this computer, returns `waiting` after opening the browser |
| `waitRemoteLogin()` | Resolves when the browser sign-in `connectRemote` opened ends |
| `cancelRemoteLogin()` | Stops waiting for that sign-in and returns its status |
| `platform` | Exposes `process.platform` |
| `remoteAccess()` | Returns saved Remote Access config plus Local Space origin and running state |
| `setLocale(locale, options)` | Persists allowlisted interface language (`en-US` or `zh-CN`) and refreshes native menus and tray; Space views also receive this method |
| `setRemoteAccess(config)` | Validates and saves config, restarting Local Space when needed; refusals return User-facing message |
| `testRemoteAccess(origin)` | Probes one external origin from main process and returns latency or failure class |
| `onRemoteAccessChanged(callback)` | Subscribes to Remote Access view updates from native menu or other trusted windows; returns unsubscribe |

The desktop shell starts no local container Supervisor; isolated worker-backed Hosted Computers belong to server deployments, and legacy `isolatedComputers` fields in `desktop-space.json` are ignored on read.

Space views load over their own origin (`https://`, or loopback `http://` in development) sandboxed without Node integration; the bundled sidecar starts only for Local Space. The shell exposes this exact thirteen-method bridge ONLY to saved Space origins (revealing no other Space's name or address):

| Method | Contract |
| --- | --- |
| `openSpaces(rect, locale?)` | Opens the Spaces picker beside the chip rectangle `rect` (CSS pixels) |
| `getSpaceLabel()` | Resolves the Space's local label, falling back to host until the saved list loads |
| `localComputerId(candidateId?)` | Resolves Computer id only when a saved pairing matches this Space and optional candidate |
| `pairLocalComputer()` | Derives Space from calling view, prompts OS confirm, resolves one-use code (or `cancelled`) |
| `onLocalComputerCode(callback)` | Subscribes to the one-use code of a native-menu pairing; returns unsubscribe |
| `onLocalComputerState(callback)` | Subscribes to terminal pairing state (`connected` after table, saved Space, process; retryable `failed`) |
| `onSpaceAttention(callback)` | Subscribes to total waiting Bot count across other Spaces; returns unsubscribe |
| `hostedRoot()` | Resolves normalized Control Plane origin for this Space, or `null` if unavailable |
| `openYourSpaces()` | Opens root view on multi-Space (`{ok:true}` or `{ok:false,message?}`); `{ok:false}` in SingleOrigin |
| `notify(payload)` | Displays one native notification naming what happened; payload carries no work content |
| `onNotificationOpen(callback)` | Subscribes to notification opens (Chat and optional Message); returns unsubscribe |
| `onOpenPhoneConnect(callback)` | Subscribes to shell **Connect Phone…** requests to open Account QR dialog; returns unsubscribe |
| `setLocale(locale, options)` | Persists allowlisted interface language (`en-US` or `zh-CN`) and refreshes native menus and tray |

Space views write their waiting count into `document.title` ([product.md](product.md#launching-and-switching-spaces)); main parses it for the chip and Spaces list.

## Space views and navigation boundaries

- **View pool**: Each Space gets its own view; inactive views detach while running. At most four Space views stay alive; opening a fifth destroys the least recently used non-active view (reloading via persisted cookies on return).
- **Root view & origin trust**: Multi-Space Control Plane origins load in an untrusted root view outside the four-view cap without Space-list access or becoming a saved Space (SingleOrigin opens none). The Spaces picker resolves Control Plane origins from saved state only, and only app-recorded origins query with the root Session.
- **Root navigation**: Root views MUST stay on their Control Plane origin except for a validated same-deployment `/__auth` URL with one nonempty `code`, no fragment, and no userinfo. The `code` MUST NOT enter saved state or logs.
- **Space navigation**: Space views MUST stay on their origin except for loopback-to-`*.localhost` redirects, Control Plane `/login` naming that Space, Your Spaces, or validated pasted invitations. Root targets from a Space view open in the root view.
- **Sync, removal & Local ticket**: Successful root returns sync the Account catalog and refresh launcher and Spaces lists; **Remove** clears the entry and visible Space cookies while keeping the root Session. After Local Space sign-in, main MAY read its `HttpOnly` cookie from Electron to request a Local ticket over loopback.

## Local Computer pairing and controllers

- **Confirmation & secrets**: `pairLocalComputer()` takes no URL; main derives the calling view's Space and confirms origin and Workspace via OS dialog (same for native menu). Main keeps pairing token and polling secret in memory, posts to `<space>/api/computers/pair`, passes only the one-use code, and polls `<space>/api/computers/pair/<device>`.
- **Pairing table**: Version-2 pairings live in `<userData>/computer/computer.json`, written solely by CLI `pairings apply` and `unpair` under `<config>/computer.json.lock` (`0600` temp file, flush, rename). `neha computer pairings --json` validates without tokens; missing tokens, non-origin URLs, mismatched keys, overlapping/symlinked Workspaces, or invalid types refuse the entire table.
- **Keys & Workspaces**: Local Space keys on portless `http://neha-<hash>.localhost` (CLI refreshes `space_url` before start; missing record fails start); other Spaces keep full origins. Local Space uses `<userData>/workspace` and Hosted Spaces use sibling `<userData>/workspaces/<slug>` (non-overlap checked by path segments).
- **Controllers**: One controller per Space owns its process, pairing, login watcher, driver state, and status, read by menu, tray, and updater. Removing a Space stops its controller and forgets its pairing; update installs quiesce every controller.

## Remote access

Only the trusted launcher and native menu manage Remote Access; Space pages receive no Remote Access bridge member.

| Field | Contract |
| --- | --- |
| `enabled` | Whether Local Space serves an external origin; off by default |
| `externalOrigin` | Canonical `https://<host>` with no path, query, fragment, credentials, or loopback host |
| `port` | Loopback port integer from 1024 to 65535; default `7337` |
| `preventSleep` | Whether to block system suspension while Remote Access runs; on by default |
| `trustedProxies` | Comma-separated list passed as `NEHA_TRUSTED_PROXIES` (default `127.0.0.1,::1`; empty trusts none) |

- **Spawn & bind**: While enabled, main MUST start Local Space with `--port <port>`, the external origin, and `NEHA_TRUSTED_PROXIES`; while disabled, `--port 0` and neither variable. Bind failures MUST open a native dialog naming the port and offering Remote Access settings without selecting another port.
- **Probing & sleep**: `testRemoteAccess` MUST send HTTPS `GET <origin>/healthz` from main (5-second timeout), mapping cert errors to `tls`, `3xx`/`403`/`404` to `host`, timeout to `timeout`, and network errors to `unreachable`. `prevent-app-suspension` MAY run only while `enabled`, `preventSleep`, and a running Local Space hold.
- **Menu & tray**: Native menu shows `Remote Access: Off` (**Remote Access Settings…**) or `Remote Access: On (127.0.0.1:<port>)` (**Connect Phone…** if Local Space saved, settings, **Turn Off Remote Access**). Tray folds it into a status submenu (omitted when off without Local Space); **Connect Phone** sends `desktop:space-open-phone-connect` (or `#connect-phone` if closed).

## Desktop updater

- **Engine & isolation**: `electron-updater` owns feed, download, SHA-512 verification, and NSIS handoff through `latest.yml` (no custom feed, second downloader, or manifest). Unpackaged and nightly builds disable automatic checks, `autoDownload` MUST be `true` on Stable (MAY be `false` on Beta), `autoInstallOnAppQuit` MUST be `false`, and only `neha://ui` receives updater IPC.

Before calling `quitAndInstall(true, true)`, the shell MUST complete this order:

1. Enter `Installing` and stop further update checks.
2. Await `cleanup()` until the Local Computer and bundled sidecar exit, with a 15-second limit.
3. Copy `<spaceHome>/host/host.db`, every `<spaceHome>/spaces/<id>/db/neha.sqlite3`, and legacy `<spaceHome>/db/neha.sqlite3` (each with `-wal` and `-shm` when present) into `<userData>/space-db-backup.tmp/`.
4. Atomically replace `<userData>/space-db-backup/` with the completed temporary backup.
5. Set `quitting` and `cleanupDone` so `before-quit` permits exit, then call `quitAndInstall(true, true)`.

A timeout or backup failure MUST abort installation and restore `Ready`. The shell MUST NOT copy `<spaceHome>/blobs/` or the rest of the Space home.
