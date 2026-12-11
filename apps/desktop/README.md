# Neha Desktop

The local-first desktop shell. It keeps the Spaces saved on this computer and
shows one at a time. A Local Space runs a bundled Space; every other Space loads
its own browser client. The start page, the Spaces page, and the Space share one
UI build, one design system, and one sign-in.

Each Space gets a view of its own, so switching keeps every Space's session and
every page keeps reporting the work it waits on through its title. At most four
Space views stay alive; a Space beyond that loads again from its cookie when the
User returns to it. A deployment root gets a separate view outside that limit.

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
- `NEHA_DESKTOP_HOME` — the app's user-data directory, useful in tests.
- `NEHA_DESKTOP_CAPTURE` — write a screenshot of the loaded page and quit.

## Your Spaces

The first launch shows **Your Spaces**:

- A saved Space shows that Space in the window.
- **Add a Space** takes an `https://` address (loopback `http://` is allowed for
  development) or an invitation link, checks it, and loads that Space page: a
  normal sign-in, or the invitation page when the address is an invitation link.
- **This computer** starts the bundled `neha serve` with the unified default
  and opens its one-time `Setup:` link; the User creates the Space Owner account
  with a username and password and signs in there. The entry disappears once
  this computer has a Local Space.

The list is saved in `desktop-space.json` under the app's user data. Opening it
also asks each deployment root the Account is signed in to for the Spaces it can
open, and adds the missing ones to **Hosted Spaces**. A catalog Space that leaves
the Account is forgotten here, closing its page and clearing its cookies; a Space
removed here stays hidden until Add a Space names it again.

A later launch opens the Space it showed last. A missing or expired session
shows the Space's own sign-in page for a Local or Standalone Space. A Space that
uses a deployment root opens that root's sign-in page in the root view and
returns through `/__auth` after sign-in. The shell never signs in for the User.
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
keeps the deployment root session that the other saved Spaces share, so it does
not leave or delete the Space. The Local
Space entry offers no Remove and no rename.

The window title names the Space: `Acme — Neha`, and `(2) Acme — Neha` while two
Bots in it wait on the User.

Opening a Hosted Space never starts the bundled Space or the local Computer
daemon.

### Deployment root view

A Space that signs in through a deployment root opens that root from Account →
Your Spaces in its own view. The root view shares the app's host-only root
Session for that deployment, so one sign-in covers its Spaces. It creates no
saved Space entry, never becomes the last Space, and gets no saved-Space
controls.

The root view stays on its root origin. Its only cross-origin trip is a
same-deployment Space `/__auth?code=…` handoff with one nonempty code; the shell
validates the deployment and keeps the code out of saved data and logs. The
native menu returns to the Space that opened Your Spaces.

Returning to a Space, including a successful handoff, syncs the Account catalog
and refreshes **Your Spaces** and **Spaces**. A failed return leaves both
unchanged.

## Local Computer

The **This computer** choice carries an explicit, unchecked Local Computer
checkbox. Checking it gives the shell consent to start the bundled Local Computer.

The daemon starts only after the local Space has a signed-in session. The shell
asks the Space for a one-use ticket with that session and pairs this machine.

A Hosted Space offers **Connect this computer** in Settings → Personal →
Personal Computers and in the native **Local Computer** menu. The main process
derives the Space from the page that asked, shows an operating-system
confirmation that names the Space and the Workspace, and only then starts a
pairing. The machine's token and polling secret stay in the main process; the
Space page receives only the one-use code it approves through its signed-in
session.

Each paired Space has its own daemon, credential, and Workspace. The Local Space
keeps `<userData>/workspace`; a Hosted Space uses
`<userData>/workspaces/<slug>`. A Local Space that restarts on a new random port
has its saved pairing URL refreshed before the daemon starts, so the port never
strands the pairing.

The **Local Computer** menu reads every managed daemon's structured connection,
viewer and control events from stderr. It names the active Space's state and
offers **Connect this computer…**, **Start for <Space>**, or **Stop for
<Space>**; with more than one Space running it adds each Space's Stop action and
**Stop All Local Computers**. **Stop** closes the selected daemon's stdin so it
releases held input and ends its screen sessions before it exits. Chat remains
available.

Removing a Space stops that Space's Local Computer and forgets only its own
pairing.

On Windows a restricted token at Low integrity fences granted shell commands.
The Bot folder, private temporary directory, and accepted grants and run directory
are writable. See [the platform write fences](../../docs/computer.md#the-local-computers-workspace-and-the-write-fence).

On macOS and Windows the Local Space starts no Hosted Computer. The launcher says
that the Local Computer is what lets its Bots run commands and use files on this
machine.

### Isolated Hosted Computers

**This computer** also offers **Use isolated Hosted Computers (Docker)**, off by
default and saved with the Local Space. Turned on, the shell starts the bundled
`neha supervisor` before the Space, points the Space at it
(`NEHA_WORKER_SUPERVISOR_URL`, `NEHA_WORKER_SUPERVISOR_TOKEN`,
`NEHA_BOT_SPACE_URL=http://host.docker.internal:<bridge_port>`, and
`NEHA_BOT_HOST=localhost`), and registers the Space's port with
`PUT /v1/local-space` once the Space listens. `NEHA_PUBLIC_URL` comes only from
Remote Access below; the Supervisor never supplies one.
The Bots then get Worker-backed Hosted Computers in containers; see
[Run Hosted Computers in local containers](../../docs/computer.md#run-hosted-computers-in-local-containers).

The Supervisor is a local service like the Space and the Local Computer: it
stops after the Space when the Local Space stops, Neha quits, or an update
installs, and a running Supervisor makes an update ask before it restarts. A
Supervisor that cannot start, because no supported container engine answers,
never fails the Local Space: the shell says so in a native dialog and the Space
runs without isolated Hosted Computers. While the checkbox is off the shell
starts no Supervisor and needs no container engine.

## Remote Access

Remote Access lets a phone reach this computer's Local Space through a reverse
proxy or tunnel the User runs. The trusted launcher edits it
(`neha://ui/desktop.html?remote-access=1`); a Space page never receives the
configuration or the connectivity probe. The record is saved with the Space
list and reads as off for a file written before the feature existed:
`{ enabled, externalOrigin, port, preventSleep, trustedProxies }`, defaulting to
off, an empty origin, port `7337`, sleep prevention on, and `127.0.0.1,::1`.

The shell validates the record before saving it: the external address must be
one canonical `https:` origin with a host and no credentials, path, query, or
fragment, and it must not name this computer (`localhost`, `*.localhost`, or a
loopback address); the port must be a complete integer from 1024 to 65535; the
proxy list is one comma-separated string of at most 512 characters, and every
entry must be an IP address, an address with a 0-32 or 0-128 prefix, or a DNS
hostname (labels of 1-63 letters, digits, and interior hyphens; at most 253
characters). The empty list is valid and trusts no proxy; empty entries inside
a non-empty list are refused. Turning the switch off ignores the
address for the next start but keeps the last usable one for the next enable.

With Remote Access on, the Local Space starts as `neha serve --port <port> --ui
<ui>` with `NEHA_PUBLIC_URL=https://<host>` and
`NEHA_TRUSTED_PROXIES=<list>`; with it off the Space keeps `--port 0` and both
variables are removed. A pinned port that is already in use is an explicit
failure: the shell waits for the child's stdio to close, tells a real socket
collision apart from a permission or unavailable-address bind failure, and only
then names the port in a native dialog with **Open Remote Access settings** and
**Not now**. It never falls back to a random port. Changing the saved settings
while the Local Space runs stops and starts it once; changing them while it is
stopped only saves them for the next start. Saves and the menu's Turn off are
serialized, and a restart that fails still keeps the settings and returns a
warning so the launcher can offer Try again.

With Remote Access on, sleep prevention on, and the Local Space running, the
shell holds Electron's `prevent-app-suspension` blocker so the proxy target
stays reachable; turning any of those off, stopping the Space, or quitting
releases it. **Test connection** probes `<externalOrigin>/healthz` from the
main process with a five-second timeout and no redirects: a 2xx with exactly
`ok` (at most 16 bytes) reports its latency, certificate errors report a TLS
problem, a redirect or 403/404 reports the proxy not passing the Space's Host,
a timeout reports a timeout, and every other answer reports unreachable. An
error page is never read.

### macOS window and menu

On macOS the window closes to the Dock instead of quitting: the Local Space and
Local Computer keep running. The Dock icon or the menu bar status item shows the
window again.

**Neha → Quit when window closes** makes the red close button quit the app
instead. It is off by default and is saved with the Space list.

The menu bar has one **Neha** menu, then **Spaces**, **Local Computer**,
**Remote Access**, **Edit**, and **Window**. The menu bar status item shows the
highest Local Computer state across Spaces and offers **Show Neha**, each
running Space's Stop action, **Stop All Local Computers**, and **Quit Neha**.

On every platform the **Remote Access** menu shows
`Remote access: Off` or `Remote access: On (127.0.0.1:<port>)`, opens the
settings section, offers **Connect phone…** (only when on) to focus the Local
Space and open its Connect phone dialog, and offers **Turn off Remote Access**
(only when on) to save it off and restart or leave the Space as appropriate.
Connect phone passes `#connect-phone` into the page's first navigation, except
while a fresh Space still needs its `/setup` token. The macOS and Windows status
items mirror the same status and actions; on Windows a left click shows the
window.

## Updates

Packaged Stable builds check the official GitHub Releases after 20 seconds and
every 12 hours. A newer Strict SemVer release downloads in the background. The
Neha menu and the feet of the trusted launcher and Spaces page show progress;
when the download is ready, **Restart to Update** installs it. Closing Neha
normally never starts the installer.

Development builds and Nightly test builds do not check or self-update. A manual
check says so and offers the official Releases page. There is no custom update
source or channel switcher.

Before restarting, Neha stops every Local Computer and the bundled Local Space and
waits for them to exit. If they do not stop within 15 seconds, the update is
cancelled. Before an update, Neha copies the unified `host/host.db` and every
`spaces/<space_id>/db/neha.sqlite3`, including existing `-wal` and `-shm` files,
to `<userData>/space-db-backup/`; File bytes are never copied. A failed backup
cancels the update and leaves Neha running. The dismissed version and the
**Receive Beta previews** choice are stored in
`<userData>/desktop-update.json`.

A Beta package starts on the Beta track: `electron-updater` runs with
`allowPrerelease` on, `allowDowngrade` off, and `autoDownload` off, so the footer
offers **Download vX** and **Release notes** before anything is fetched. The
switch in that footer turns the track off without writing
`autoUpdater.channel`; the next Stable release is how the app returns to the
Stable track, and no install ever downgrades.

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
number is present. A version the updater cannot parse, or the `0.0.0`
placeholder, is treated as a test build. Release packaging sets
`NEHA_DESKTOP_UPDATE_CHANNEL=stable` or `beta` and injects the workspace CalVer
version (`2026.12.0` or `2026.12.0-beta.1`).

## Older alpha data

Older desktop alphas used the flat single-Space layout. When the bundled
Space home contains a previous-release layout — including `db/neha.sqlite3`,
`db.sqlite`, `home.json`, `attachments/`, `pages/`, `space.json`, `identity.db`,
or its `db/` directory — the shell renames the whole home to
`neha.home.alpha-<timestamp>` beside it and logs the archive path. It never
migrates or deletes that data. The old automatic `account.json` is also archived,
and the next local Space starts from the chooser with the unified setup flow.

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

The script builds the release sidecar for the host architecture
(`aarch64-apple-darwin` on Apple Silicon, `x86_64-apple-darwin` on Intel), builds
the UI, stages both under `resources/`, and runs electron-builder for `dmg` and
`zip`. Use `--arch arm64` or `--arch x64` to choose an architecture, and
`--version YYYY.M.N` to package a Stable version without editing `package.json`.
The result is `dist/Neha-<version>-mac-<arch>.dmg` and `.zip`. Add
`x86_64-apple-darwin` with `rustup target add` before packaging `--arch x64` on
Apple Silicon.

Signing reads `CSC_LINK` and `CSC_KEY_PASSWORD`. Notarization also needs
`APPLE_API_KEY`, `APPLE_API_KEY_ID`, and `APPLE_API_ISSUER`, with `APPLE_API_KEY`
naming the `.p8` file. Without a certificate the script disables identity
discovery, appends `-preview` to a non-nightly default version so the updater treats it
as a test build, and writes an ad-hoc-signed preview package. `--publish always`
requires a Stable `YYYY.M.N` version plus signing and notarization credentials; it checks the app and sidecar
architecture, hardened-runtime signatures, `spctl`, and stapled notarization
ticket first, then uploads the architecture-specific `.dmg`, `.zip`, and
`.zip.blockmap` files to the draft release `v<version>` with `gh` (leaving a
merged dual-architecture `latest-mac.yml` to the release workflow).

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
architecture. Windows runtime tests cover the Local Computer fence. A GUI session
on a developer machine is still the place to inspect the window chrome and
exercise a real release-to-release update.

## Logs

The shell writes `neha-desktop.log` in Electron's per-user logs directory
(`%APPDATA%\Neha\logs` on Windows, `~/Library/Logs/Neha` on macOS,
`~/.config/Neha/logs` on Linux) and rotates it at 5 MB. The file stays on this
machine: it is never uploaded, and it can contain local paths. **Neha → Open
Logs Folder** opens it; a failed start shows the last lines with the path.
Startup stdout is not copied because it can carry an invitation secret.
