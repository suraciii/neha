# Desktop client

[product.md](product.md) states what the desktop shell shows. This document states host trust boundaries, preload bridge classes, pairing storage, Remote Access spawning, and updater guarantees.

## Authority

Owned by client. Wraps [Client](../design.md) and interacts with [Space](../../space/design.md) and [Computer](../../computer/design.md); releases live in [release.md](../../../eng/release.md).

## Laws

1. Only `neha://ui` views (`desktop.html` and `spaces.html`) are trusted and MAY access the saved Space list, launcher bridge, Remote Access configuration, or updater IPC.
2. A Space view MUST run sandboxed with no Node integration and MUST NOT navigate outside its origin except through explicit allowlisted transitions.
3. The main process MUST NEVER expose pairing tokens, polling secrets, or `HttpOnly` session cookies to any renderer.
4. Only the bundled CLI MAY write `<userData>/computer/computer.json`, under a file lock with atomic `0600` replacement.

## Preload isolation and bridge classes

`neha://ui` serves `desktop.html` and `spaces.html` from built local assets with no remote content. Each page class receives strictly its own context-isolated preload bridge:

| Page class | Isolation | Allowed bridge scope |
| --- | --- | --- |
| Trusted `neha://ui` (`desktop.html`, `spaces.html`) | Context-isolated, no Node | Launcher, Space list, Remote Access, locale, updater |
| Saved Space views | Sandboxed, context-isolated, no Node | Per-Space bridge (no cross-Space metadata), locale sync |
| Multi-Space root and foreign pages | Sandboxed, context-isolated, no Node | None |

- **Zero arbitrary IPC**: Preloads MUST NOT expose generic IPC channels or accept caller-supplied Space URLs for privileged actions. Main derives Space identity from the calling view, validates locale (`en-US`, `zh-CN`), parses waiting counts from `document.title` ([product.md](product.md#launching-and-switching-spaces)), and starts no Supervisor.

## Space views and navigation boundaries

- **Pool & root**: At most four Space views stay alive (LRU eviction reloads via cookies). Multi-Space Control Plane origins load in an untrusted root view outside that cap without becoming saved Spaces.
- **Navigation allowlists**: Root views stay on their origin except for a validated same-deployment `/__auth` URL with one nonempty `code` and no fragment or userinfo (never saved or logged). Space views stay on their origin except for loopback-to-`*.localhost`, `/login`, Your Spaces, or validated invitations (root targets open in root view).
- **Trust & Local ticket**: Only app-recorded Control Plane origins query with the root Session; **Remove** clears Space cookies while keeping the root Session. After Local sign-in, main MAY read its `HttpOnly` cookie solely to request a Local ticket over loopback.

## Invitation links

The installer registers `neha:` as an OS protocol; an unpackaged run opts in with `NEHA_DESKTOP_PROTOCOL=1`. Links arrive as `open-url` on macOS and as argv on Windows and Linux (cold start and `second-instance`). The shell accepts only `neha://join?code=…&origin=…`, validates `origin` with the **Add a Space** policy, and redeems the code through `session.defaultSession`, so the Host cookie lands in the Space view's jar; it then saves and opens the returned address. Malformed or refused links open nothing and are logged without their code.

## Local Computer pairing and controllers

- **Pairing secrets**: Pairing derives Space from the calling view and confirms origin and Workspace via OS dialog. Main keeps tokens and polling secrets solely in memory, passing only the one-use code.
- **Table**: `<userData>/computer/computer.json` is written solely by the bundled CLI under lock with atomic `0600` replace. Any corrupt entry, missing token, key mismatch, or overlapping or symlinked Workspace MUST refuse the table.
- **Keys & controllers**: Local Space keys on portless `http://neha-<hash>.localhost`; Hosted Spaces key on full origins with sibling Workspaces. One controller per Space stops on removal and quiesces on update.

## Remote access

- **Config & spawn**: Only trusted windows and menus configure Remote Access (non-loopback `https://<host>`, port `1024–65535` default `7337`, `preventSleep`, `NEHA_TRUSTED_PROXIES`). Enabled binds that port (bind failure MUST NOT pick another); disabled binds an ephemeral port with no external origin or proxy trust.
- **Probe & sleep**: Main probes external HTTPS health (5-second timeout) distinguishing TLS, host-header, timeout, and network failures. Sleep prevention runs only while Remote Access, `preventSleep`, and Local Space are active.

## Desktop updater

`electron-updater` owns feed, download, SHA-512 check, and NSIS handoff via `latest.yml`. Unpackaged and nightly disable auto-checks, `autoDownload` MUST be `true` on Stable (MAY be `false` on Beta), `autoInstallOnAppQuit` MUST be `false`, and only `neha://ui` gets updater IPC.

Before `quitAndInstall(true, true)`, the shell MUST:

1. Enter `Installing` and stop update checks.
2. Await Local Computer and sidecar exit (15-second limit).
3. Copy `<spaceHome>/host/host.db`, `<spaceHome>/spaces/<id>/db/neha.sqlite3`, and legacy `<spaceHome>/db/neha.sqlite3` (with `-wal`/`-shm`) to `<userData>/space-db-backup.tmp/`.
4. Atomically replace `<userData>/space-db-backup/` with the backup.
5. Permit exit in `before-quit` and call `quitAndInstall(true, true)`.

Timeout or backup failure MUST abort and restore `Ready`. The shell MUST NOT copy `<spaceHome>/blobs/` or other Space files.
