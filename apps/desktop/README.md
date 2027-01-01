# Neha Desktop

The local-first desktop shell. It keeps the Spaces saved on this computer and
shows one at a time. A Local Space runs a bundled Space; every other Space loads
its own browser client. The start page, the Spaces page, and the Space share one
UI build, one design system, and one sign-in.

Each Space gets a view of its own, so switching keeps every Space's session and
every page keeps reporting the work it waits on through its title. At most four
Space views stay alive; a Space beyond that loads again from its cookie when the
User returns to it. The Console gets a separate view outside that limit.

The shell uses the local `target/debug/neha` or an explicit `NEHA_BIN`; the
packaged Windows build stages a release `neha.exe` under `resources`.

## Run

From this directory:

```sh
pnpm install
pnpm start
```

The shell needs a built browser client at `ui/dist` with `index.html`,
`desktop.html`, and `spaces.html`. Build it with the repository UI command, or set `NEHA_UI_DIR`
to an existing `ui/dist`.

Environment:

- `NEHA_BIN` — the `neha` sidecar to run.
- `NEHA_UI_DIR` — the built client directory.
- `NEHA_HOME` — the Space data directory; defaults to `<userData>/space`.
- `NEHA_DESKTOP_HOME` — the app's user-data directory, applied before logging and the single-instance lock.
- `NEHA_DESKTOP_FLAVOR` — `dev` (default for unpackaged source runs) or `stable`.
- `NEHA_WORKSPACE_BASE` — the directory new Workspaces are placed under; defaults to `~/.neha` for `Neha` and `~/.neha-dev` for `Neha Dev`.
- `NEHA_DESKTOP_CAPTURE` — write a screenshot of the loaded page and quit.

### Side-by-side `Neha Dev`

Unpackaged `pnpm start` runs automatically use the **`Neha Dev`** identity
(`ai.neha.desktop.dev`, `<appData>/Neha Dev`, `~/.neha-dev`, `neha-dev://`,
cobalt-blue dev icon, automatic updates disabled), so running from source never
shares a single-instance lock or migrates an installed **`Neha`** profile.

To build a side-by-side installable **`Neha Dev`** package alongside **`Neha`**,
pass `--flavor dev` (or set `NEHA_DESKTOP_FLAVOR=dev`):

```sh
pnpm package:mac -- --flavor dev
pnpm package:win -- --flavor dev
```

## Your Spaces

With no saved Spaces, the app opens the welcome screen (**Neha is here**).

- **Start on this computer** starts the bundled Local Space and opens setup or
  sign-in. During setup, create the Space Owner account with a username and password.
- **Connect to Neha remotely** asks for an invitation link or an `https://`
  Space address. Choose **Connect** to open the invitation or sign-in page.
  **Back** or Escape returns to the welcome page.

With saved Spaces, **Your Spaces** offers **Add a Space** for the same links
and addresses. Both forms also accept a direct connect code
(`neha-connect/1:…`), a link whose fragment carries `#p2p=`, and loopback
`http://` for development.
You can still start locally until this computer has a Local Space.

The list is saved in `desktop-space.json` under the app's user data. Opening it
also asks each Control Plane the Account is signed in to for the Spaces it can
open, and adds the missing ones to **Hosted Spaces**. A catalog Space that leaves
the Account is forgotten here, closing its page and clearing its cookies; a Space
removed here stays hidden until Add a Space names it again.

A later launch opens the Space it showed last. A missing or expired session
shows the Space's own sign-in page for a Local or single-origin Hosted Space. A
Space on a subdomain Hosted Deployment signs in at the Control Plane: the shell
opens its sign-in page in the Console view and returns through `/__auth` after
sign-in. The shell never signs in for the User.
A Hosted Space must be served over `https`, normally by a trusted TLS proxy in
front of its loopback listener with `NEHA_PUBLIC_URL` set; see
[Quick start](../../docs/quickstart.md#connect-a-client-over-the-network).

**Spaces → Spaces…** on macOS, or **Neha → Spaces…** elsewhere
(`Ctrl/Cmd+Shift+K`), opens the Spaces page: the same list, beside the Space
chip, without forgetting anything. The roster's top line holds that chip in the
desktop app: the Space's label, and how many Bots wait in the other Spaces.
Choosing it opens the Spaces page too.

A synced Space shows its Account name; a Space added by address shows its host.
Renaming sets this computer's label, and clearing it falls back to the Account
name, then the host. The label stays in the app's own list and never changes the
Space's record.

**Remove from this app** asks first, asks the Space to end this computer's
Space session, removes the entry, and clears the Space cookies it can see. It
keeps the Control Plane session that the other saved Spaces share, so it does
not leave or delete the Space. The Local
Space entry offers no Remove and no rename.

The window title names the Space: `Acme — Neha`, and `(2) Acme — Neha` while two
Bots in it wait on the User. The Console view is titled `Console — Neha`
(`控制台 — Neha` in Chinese).

Opening a Hosted Space never starts the bundled Space or the local Computer
daemon.

### Direct Spaces

The Local Space enables Direct access by default. A direct connect code, or a
link whose fragment carries `#p2p=`, pairs this computer as a Client and saves a
direct Space. The one-time code is written to a `0600` file inside the app's
private `direct` directory and passed to `neha bridge` only by path; the code
never appears on argv or in a log, and the file is removed once the bridge
answers. The bridge writes a private descriptor naming its fresh loopback origin
and capability cookie. The shell sets `_neha_bridge_gate` (and on first pairing
the Host Session cookie) only on that exact bridge origin, in a persistent
Electron session partition (`persist:direct-<slug>`) private to the Space, so
the cookies never mix with the default session or another Space. It saves the
Space under its stable canonical peer origin
(`https://<slug>.p2p.neha.invalid/`), and loads the bridge address.

A bridge port changes every time the shell starts one. A saved direct Space
keeps its canonical key and metadata (`direct.stateFile`), and opening it starts
or restarts `neha bridge --state-file <state> --descriptor-file <descriptor>`
before loading the new bridge origin in the same isolated partition; a restart
refreshes only the gate cookie and keeps the persisted Host Session cookie. A bridge that exits unexpectedly is
cleaned up, marks its Space offline, and is restarted from saved state the next
time the Space opens. Removing the Space or quitting the app stops the bridge
child, clears its bridge cookies, and (on remove) deletes its pairing state.
Adding a Space from the trusted list accepts a connect code or `#p2p=` link in
the same field as a Space address.

### Console view

A Hosted Space opens its Console from Account → Your Spaces in its own view.
The Console view shares the app's host-only Control Plane Session for that
deployment, so one sign-in covers its Spaces. It creates no saved Space entry,
never becomes the last Space, and gets no saved-Space controls. Opening the
Console for a single-origin Hosted Space does not add that origin to the saved
root list or create a phantom `default.<host>` Space.

The Console view stays on its root origin. Its only cross-origin trip is a
same-deployment Space `/__auth` handoff with one nonempty `code` and an optional
`to=settings`, as in `/__auth?code=…&to=settings`; the shell validates the
deployment and keeps the code out of saved data and logs. A handoff with
`to=settings` opens the Space's Settings. The native menu returns to the Space
that opened Your Spaces.

A single-origin Hosted Deployment serves its Console and its one Space from the
same origin. For a Hosted Space, the shell still opens `/console*`, `/admin*`,
`/account`, and `/your-spaces` only in the Console view, which has no preload
bridge, so a bridged Space view never loads a Console page. A Console link back
to the Space's own pages switches to the Space's bridged view and loads the
page there, so the Console view never renders Space UI. A remote Space whose
topology the shell cannot confirm opens its root rather than a Console address.

Returning to a Space, including a successful handoff, syncs the Account catalog
and refreshes **Your Spaces** and **Spaces**. A failed return leaves both
unchanged.

## Language and time zone

The interface language and the time zone used for dates are saved in
`desktop-space.json` beside the Space list. Until either is saved, the app
follows this computer: the interface uses the first supported language in the
system's preference order (Simplified Chinese or English), and dates use the
system time zone.

Changing either in Settings → Personal → Preferences saves it for the app, not
for one Space, so a restart, an update, or a new random port for the Local Space
keeps the choice, and the native menus, tray, and every Space view agree. Choose
**Follow system** in either row to drop the saved value and follow the computer
again.

Theme and Run details are not in `desktop-space.json`; each Space view keeps its
own choice for them.

## Local Computer

Starting the bundled Local Space starts this computer's Local Computer, which
asks for the owner's consent in Chat on a Bot's first use before its Bots run
commands natively. **Only {Bot}** allows that Bot there and **Allow all Bots on {Computer}** sets
the Local Computer to Run directly; the owner can change the policy in Settings → Approvals.

The daemon starts only after the local Space has a signed-in session. The shell
asks the Space for a one-use ticket with that session and pairs this machine.

A Hosted Space offers **Add this computer to {space}** in Settings → Personal →
Personal Computers. The main process derives the Space from the page that
asked, shows an operating-system confirmation that names the Space and the
working directory, and only then starts a pairing. The machine's token and polling
secret stay in the main process; the Space page receives only the one-use code
it approves through its signed-in session. The same explicit action repairs a
pairing the Space dropped (for example after a Remove from another client).

Each paired Space has its own daemon, credential, and working directory. A new Local
Space uses `~/.neha/local` (`%USERPROFILE%\.neha\local` on Windows), and any
other Space paired for the first time uses `~/.neha/<space-slug>`, under
`NEHA_WORKSPACE_BASE` when set. A pairing that already saved a working directory in
`computer.json` keeps that path, including the earlier `<userData>/workspace`
and `<userData>/workspaces/<slug>` roots; the shell starts every daemon with the
saved root, so a Change in Settings survives restarts. A Local Space that
restarts on a new random port has its saved pairing URL refreshed before the
daemon starts, so the port never strands the pairing.

While Neha runs, the shell starts a daemon for every saved remote Space this
computer was explicitly added to and keeps them online across Space switches.
A daemon that exits or times out retries with bounded backoff; only a credential
refusal or Quit stops it. A Space without a saved pairing is never paired or
started automatically.

The **Local Computer** menu and tray read every managed daemon's structured
connection, viewer and control events from stderr and show read-only status:
the active Space's state and, with more than one Space running, the aggregate
state. **Quit Neha** closes each daemon's stdin so it releases held input and
ends its screen sessions before exiting. Chat remains available.

Removing a Space stops that Space's Local Computer and forgets only its own
pairing.

On Windows and macOS the Local Computer runs commands and file tools natively
as the signed-in user after the owner's explicit consent. Its execution policy
in Settings decides what asks, and the built-in file tools still refuse Neha's
own configuration directories. See [what still protects the
machine](../../docs/computer.md#what-still-protects-the-machine).

On macOS and Windows the Local Space starts no Hosted Computer; the native
Local Computer enabled in Local mode is what lets its Bots run
commands and use files on this machine. Users who want isolated Docker-backed
Hosted Computers run a server deployment (such as Docker Compose) and connect
to it from the desktop app.

## Remote Access

Remote Access lets a phone reach this computer's Local Space through a
self-hosted Neha Relay (the default) or a reverse proxy or Tailscale Serve the
User runs. The trusted launcher edits it
(`neha://ui/desktop.html?remote-access=1`); a Space page only has a read-only
button that asks the shell to open the settings. No official relay address is
prefilled. The record is saved with the Space list and reads as off for a file
written before the feature existed:
`{ enabled, mode, relayUrl, externalOrigin, port, preventSleep, trustedProxies, direct, directRelayUrl, directCaSha256 }`,
defaulting to off, mode `relay`, an empty relay URL and proxy origin, port
`7337`, sleep prevention on, `127.0.0.1,::1`, Direct access on, and an empty
direct relay origin and CA fingerprint. A record that omits Direct access
reads as on, so an older shell keeps the default. A saved record without a
mode migrates to `proxy` when Remote Access was on, so an old proxy setup
keeps working.

The launcher's Remote Access view shows **Direct access** at the top as the
Local Space's own switch (on by default). Under the switch, **Connect a
device** appears while the Local Space runs and opens its Account pairing
view, and, while Direct access is on, the **Relay for access away from home
(Optional)** fold, collapsed by default, holds **Relay address**
(`directRelayUrl`, one canonical `https://` origin saved when present; unlike
the public web relay it may name an IP address or a private host) and the
optional **Relay certificate fingerprint** (`directCaSha256`, the 64
hexadecimal digits of the SHA-256 of the relay's CA certificate, saved in
lowercase). The fingerprint applies only while an origin is set: saving with
the origin cleared drops the saved fingerprint and ignores the fingerprint
draft. **Enable Remote Access** and the web or relay controls sit below as an
optional fold for public access. Turning Direct access off, or changing its
saved direct relay origin or fingerprint, restarts a running Local Space even
while Remote Access is off. Direct access needs no Remote Access enable:
unless the saved record sets `direct: false`, every Local Space start passes
`--direct`, `--direct-relay <origin>` when `directRelayUrl` is set, and
`--direct-ca-sha256 <hex>` when a fingerprint is saved beside it, and
inherited direct-relay environment variables are removed. The launcher passes
no static token for the direct relay, so that relay runs in `signed_ticket`
mode.

The shell validates the record before saving it. In relay mode, `relayUrl` must
be one canonical `https:` origin for a public DNS hostname, with no credentials,
path, query, fragment, IP literal, or `localhost`; a bare DNS hostname such as
`relay.example.com` is accepted and saved as `https://relay.example.com`. The
invite token is write-only, at most 512 visible ASCII characters with no
non-ASCII or control characters, and is required whenever relay mode is enabled
unless the saved relay address is unchanged and a token is already stored.
Changing the relay address requires the new relay's token and never reuses the
old one; a stale token is dropped when the address changes in a save that does
not enable relay mode, and the launcher offers an explicit clear-saved-token
action. The external proxy
address must be one canonical `https:` origin with a host and no credentials,
path, query, or fragment, and it must not name this computer (`localhost`,
`*.localhost`, or a loopback address). The port must be a complete integer from
1024 to 65535; the proxy list is one comma-separated string of at most 512
characters, and every entry must be an IP address, an address with a 0-32 or
0-128 prefix, or a DNS hostname (labels of 1-63 letters, digits, and interior
hyphens; at most 253 characters). The empty list is valid and trusts no proxy;
empty entries inside a non-empty list are refused. Turning the switch off
ignores the draft for the next start but keeps the last usable addresses for
the next enable.

The invite token is never sent back to a page and never logged. It lives at
`$NEHA_HOME/host/relay-token`, inside the Space's private home. A new token is written atomically
with mode `0600` (temporary file in the same directory, file and directory fsync,
chmod, rename, cleanup on failure); the view only reports `hasRelayToken`. The
same path is passed to the child. With relay Remote Access on, the Local Space
starts as `neha serve --port 0 --ui <ui> --relay <relayUrl> --relay-token-file
$NEHA_HOME/host/relay-token` (plus `--direct` unless Direct access is off) and
receives no relay environment variables, so a
stale `NEHA_RELAY_URL` or `NEHA_RELAY_TOKEN` in the shell environment is
removed; the Local Computer daemon and the pairing CLI children remove the same
variables. With proxy Remote Access on, it starts as `neha serve --port <port>
--ui <ui> --direct` with `NEHA_PUBLIC_URL=https://<host>` and
`NEHA_TRUSTED_PROXIES=<list>`; with it off the Space keeps `--port 0` and those
variables are removed, still passing `--direct` unless it is turned off.
The Local Space start parser also reads `Direct access: ready <slug>` (and an
optional `Direct relay status: connected|disconnected|auth_failed`). A pinned
proxy port that is already in use is an
explicit failure: the shell waits for the child's stdio to close, tells a real
socket collision apart from a permission or unavailable-address bind failure,
and only then names the port in a native dialog with **Open Remote Access
settings** and **Not now**. It never falls back to a random port, and relay
mode never shows that dialog because it uses `--port 0`. Changing the saved
settings while the Local Space runs stops and starts it once, and a new relay
token restarts an enabled relay Space even when the other fields are unchanged.
Any save that leaves Remote Access enabled (including the first enable and a
retry) starts a stopped Local Space as part of the same save, so the first Save
is the whole action; draft changes saved while Remote Access is off wait for
the next start. Saves and the menu's Turn off are serialized, and a restart
that fails still keeps the settings and returns a warning so the launcher can
offer Try again without re-submitting the write-only token.

With Remote Access on, sleep prevention on, and the Local Space running, the
shell holds Electron's `prevent-app-suspension` blocker so the Space stays
reachable; turning any of those off, stopping the Space, or quitting releases
it. In relay mode the shell reports `connecting` itself when it starts the
child, and listens on the child's standard output for `Relay status: connected
<origin>`, `Relay status: disconnected`, and `Relay status: auth_failed`.
Lines from a replaced or already-exited child are ignored. On `connected` it
broadcasts the view with `relayProbeStatus = "probing"` and probes the relay
origin's `/healthz` from the main process with a 15-second timeout to warm
on-demand TLS. Success stores the latency and `relayProbeStatus = "ok"`;
failure stores only the safe reason class (`tls`, `host`, `timeout`, or
`unreachable`) with `relayProbeStatus = "failed"` and never blocks the child.
The launcher shows the primary **Show phone pairing QR** only for connected and
`ok` (a legacy view without the probe field stays compatible), explains what to
check on failure (wildcard DNS, ports 80/443, the on-demand certificate, or the
Cloudflare proxy mode), and keeps the relay trust boundary visible before
connect. On `auth_failed` the page shows an explicit refusal while the child
stays alive. The QR action calls the same Local Space pairing dialog as the
native menu; the menu and tray disable **Connect phone…** while relay status is
`auth_failed` or `disconnected`, and `connectPhoneFromMenu` refuses those states
itself. In proxy mode, **Test connection** probes `<externalOrigin>/healthz`
from the main process with a five-second timeout and no redirects: a 2xx with
exactly `ok` (at most 16 bytes) reports its latency, certificate errors report
a TLS problem, a redirect or 403/404 reports the proxy not passing the Space's
Host, a timeout reports a timeout, and every other answer reports unreachable.
An error page is never read. The launcher keeps **Own HTTPS proxy** in an
advanced disclosure under the relay-first form; opening the disclosure switches
to the proxy form in one step and closing it returns to relay, so there is no
half-selected blank proxy state.

### macOS and Windows window and menu

On macOS the window closes to the Dock and on Windows to the system tray
instead of quitting: the Local Space and Local Computer keep running. The Dock
icon, menu bar status item, or Windows tray icon shows the window again.

**Neha → Quit when window closes** on macOS, the same checkbox in the
Windows menu, and the Windows tray's right-click menu make the red close button
quit the app instead. It is off by default and is saved with the Space list;
the menu and tray checkboxes stay in sync. On Windows the packaged tray uses
`resources/icon.ico`, which `win.extraResources` stages from `build/icon.ico`.

The menu bar has one **Neha** menu, then **Spaces**, **Local Computer**,
**Remote Access**, **Edit**, and **Window**. The menu bar status item shows the
highest Local Computer state across Spaces and offers **Show Neha** and **Quit
Neha**. Closing the window to the tray shows a one-time notice that Neha keeps
running in the background until Quit or the tray's Quit action.

On every platform the **Remote Access** menu shows
`Remote access: Off`, `Remote access: On (relay)` for relay mode, or
`Remote access: On (127.0.0.1:<port>)` for proxy mode, opens the
settings section, offers **Connect phone…** (only when on and, in relay mode,
not `auth_failed` or `disconnected`) to focus the Local Space and open its
Connect phone dialog, and offers **Turn off Remote Access** (only when on) to
save it off and restart or leave the Space as appropriate.
Connect phone passes `#connect-phone` into the page's first navigation, except
while a fresh Space still needs its `/setup` token. The macOS and Windows status
items mirror the same status and actions; on Windows a left click shows the
window.

## Updates

Packaged Release builds check the official release feed, published on GitHub
Releases and served through the official CDN at
`https://dl.neha.bot/releases`, after 20 seconds and every 12 hours. A newer
Strict SemVer release downloads in the background. The
Neha menu shows progress, as do the footers on **Spaces** and the launcher's
saved Space list. When the download is ready, **Restart to Update** installs it.
Closing Neha normally never starts the installer.

Packaged Nightly builds (`0.0.<N>-ci.g<sha7>`) check the official Nightly feed
at `https://dl.neha.bot/nightly/` after 20 seconds and every 6 hours. Nightly
updates are enabled only when
the packaged `Resources/app-update.yml` parses to `provider: generic` with a
clean `https://` URL (no credentials, query, or fragment); an unsigned macOS
build (which has no `app-update.yml`), a build that fell back to the `github`
provider, or an unpackaged run fails closed and shows the unsigned Nightly or
development explanation instead. Nightly accepts only a newer Nightly run
(`remote.run > current.run`), ignores CalVer and malformed versions, downloads
in the background (including blockmap differential downloads), and never
installs on quit (`autoInstallOnAppQuit = false`). A Nightly build also ignores
every Space-triggered `applySpaceUpdate` request, never switches feeds, and
never switches back to Release automatically; moving back to Release is manual
and documented in [Install Neha](../../docs/install.md#release-channels).
A Nightly build's **View changes** link opens
`https://github.com/suraciii/neha/commits/main`; the unsigned
fallback **View Nightly builds** link opens
`https://github.com/suraciii/neha/blob/main/docs/install.md#release-channels`.
Development builds do not check or self-update. There is no custom update
source or channel switcher.

Before restarting, Neha stops every Local Computer and the bundled Local Space and
waits for them to exit. The Local Space may take up to 20 seconds to finish
in-flight work before it exits; if the services do not stop within 40 seconds,
the update is cancelled. On Windows the shell asks the Local Space to stop by
closing its stdin; macOS and Linux send SIGTERM, so the same drain runs there
too. Only a Space that misses the deadline is force-killed. Before an update,
Neha copies the unified `host/host.db` and every
`spaces/<space_id>/db/neha.sqlite3`, including existing `-wal` and `-shm` files,
to `<userData>/space-db-backup/`; File bytes are never copied. A failed backup
cancels the update and leaves Neha running. While a refused Local Space awaits
recovery on its recovery page, an update skips the backup and keeps the healthy
copy already in `space-db-backup/`. The dismissed version and the
legacy `receiveBeta` preference are stored in `<userData>/desktop-update.json`.
The footer no longer exposes a Beta previews switch; existing Beta packages keep
their main-process track behavior (`allowPrerelease` on, `allowDowngrade` off,
`autoDownload` off while a Beta is offered), and no install ever downgrades.

An installer that reports an error, or does not exit Neha within the watchdog
period, also cancels the transaction and leaves the update ready to retry. A
Local Space stopped for the attempt starts again when the User chooses **This
computer**.

### Release checklist

- Tag the release `vYYYY.M.N` for Stable or `vYYYY.M.N-beta.K` for Beta, with
  the version equal to the workspace CalVer version in `Cargo.toml`.
- Build the Windows NSIS installer and publish `Neha-Setup-<version>.exe`,
  `Neha-Setup-<version>.exe.blockmap`, and `latest.yml` to the same GitHub
  Release. A Stable release must be published and not a prerelease; a Beta
  release must be published as a prerelease.
- Install the previous release on Windows, publish the newer release, and open
  the older app. Check both the native menu and the launcher or Spaces footer.
- Choose **Restart to Update**. Confirm that the new version starts, the Local
  Space still opens, and `<userData>/space-db-backup/` contains only the database
  files. Also verify that closing the app without choosing Restart does not run
  the installer.

Nightly packaging sets `NEHA_DESKTOP_UPDATE_CHANNEL=nightly` from GitHub Actions;
the packaged version is `0.0.<run>-ci.g<sha7>`, with `0.0.0-ci.local` when no run
number is present. When `NEHA_NIGHTLY_FEED_URL` is configured, the packaging
overlay writes a generic publish feed so electron-builder generates
`Resources/app-update.yml`; signed and notarized macOS builds get the feed, while
unsigned macOS builds force `publish: null` and fail closed to manual downloads.
The `0.0.0` placeholder and any version the updater cannot parse are development
builds. Release packaging sets `NEHA_DESKTOP_UPDATE_CHANNEL=stable` or `beta`
and injects the workspace CalVer version (`2026.12.0` or
`2026.12.0-beta.1`).

## Package for Windows

From this directory:

```sh
pnpm package:win
```

The script builds the release sidecar (`x86_64-pc-windows-gnu` on Linux,
`x86_64-pc-windows-msvc` on Windows), builds the UI, stages both under
`resources/`, and runs electron-builder NSIS. The result is
`dist/Neha-Setup-<version>.exe`; it is unsigned.

## Package for macOS

The app runs on macOS 13 or later, the minimum Electron 45 supports. On macOS
with the Xcode command line tools, from this directory:

```sh
pnpm install
pnpm --dir ../../ui install --frozen-lockfile
pnpm package:mac
```

The script builds the Apple Silicon release sidecar (`aarch64-apple-darwin`),
builds the UI, stages both under `resources/`, and runs electron-builder for
`dmg` and `zip`. Pass `--version YYYY.M.N` to package a Stable version without
editing `package.json`. The result is `dist/Neha-<version>-mac-arm64.dmg`,
`.zip`, and `latest-mac.yml`.

Signing reads `CSC_LINK` and `CSC_KEY_PASSWORD`. Notarization also needs
`APPLE_API_KEY`, `APPLE_API_KEY_ID`, and `APPLE_API_ISSUER`, with `APPLE_API_KEY`
naming the `.p8` file. Without a certificate the script disables identity
discovery, appends `-preview` to a non-nightly default version so the updater
does not auto-update it, and writes an ad-hoc-signed preview package. `--publish always`
requires a Stable `YYYY.M.N` version plus signing and notarization credentials; it checks the app and sidecar
architecture, hardened-runtime signatures, `spctl`, and stapled notarization
ticket first, then uploads the Apple Silicon `.dmg`, `.zip`, `.zip.blockmap`,
and `latest-mac.yml` files to the draft release `v<version>` with `gh`.

## Test

```sh
pnpm test
```

The unit tests cover `Setup:`/startup-line parsing, old flat-home archiving,
unified update backups, Space-address validation, the saved
Space list and its first shape, the title a Space page and the shell share, the
launcher's consent and remote choices, and the update state machine: build
filtering, forward-only SemVer, check deduplication, dismissal, shutdown,
database backup, and installer ordering. The nightly installer jobs install the
app, capture the chooser, open the local invitation page, and open a remote
invitation page. The macOS job also mounts the DMG and checks the sidecar
architecture. Windows runtime tests cover native Local Computer execution and its configuration-directory guard. A GUI session
on a developer machine is still the place to inspect the window chrome and
exercise a real release-to-release update.

## Logs

The shell writes `neha-desktop.log` in Electron's per-user logs directory
(`%APPDATA%\Neha\logs` on Windows, `~/Library/Logs/Neha` on macOS,
`~/.config/Neha/logs` on Linux) and rotates it at 5 MB. The file stays on this
machine: it is never uploaded, and it can contain local paths. **Neha → Open
Logs Folder** opens it; a failed start shows the last lines with the path.
Startup stdout is not copied because it can carry an invitation secret.
