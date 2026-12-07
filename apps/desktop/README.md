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
- **This computer** starts a private bundled Space and opens its normal
  first-run invitation; the User creates the Space Owner account and signs in
  there. The entry disappears once this computer has a Local Space.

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

**Neha → Spaces…** (`Ctrl/Cmd+Shift+K`) opens the Spaces page: the same list,
beside the Space chip, without forgetting anything. The roster's top line holds
that chip in the desktop app: the Space's label, and how many Bots wait in the
other Spaces. Choosing it opens the Spaces page too.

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
The **Local Computer** menu reads the managed daemon's structured connection,
viewer and control events from stderr. **Stop Local Computer** closes the daemon's
stdin so it releases held input and ends its screen sessions before it exits.
Chat remains available.

On Windows a restricted token at Low integrity fences granted shell commands.
The Bot folder, private temporary directory, and accepted grants and run directory
are writable. See [the platform write fences](../../docs/computer.md#the-local-computers-workspace-and-the-write-fence).

## Updates

Packaged Stable builds check the official GitHub Releases after 20 seconds and
every 12 hours. A newer Strict SemVer release downloads in the background. The
Neha menu and the feet of the trusted launcher and Spaces page show progress;
when the download is ready, **Restart to Update** installs it. Closing Neha
normally never starts the installer.

Development builds and Nightly test builds do not check or self-update. A manual
check says so and offers the official Releases page. There is no custom update
source or channel switcher.

Before restarting, Neha stops the Local Computer and the bundled Local Space and
waits for them to exit. If they do not stop within 15 seconds, the update is
cancelled. When `db/neha.sqlite3` exists, Neha copies it and any existing `-wal`
and `-shm` files to `<userData>/space-db-backup/`; `blobs/` is never copied. A
failed backup cancels the update and leaves Neha running. The dismissed version
is stored separately in `<userData>/desktop-update.json`.

An installer that reports an error, or does not exit Neha within the watchdog
period, also cancels the transaction and leaves the update ready to retry. A
Local Space stopped for the attempt starts again when the User chooses **This
computer**.

### Release checklist

- Tag the release `vX.Y.Z`, with `X.Y.Z` equal to the workspace version in
  `Cargo.toml`.
- Build the Windows NSIS installer and publish `Neha-Setup-<version>.exe`,
  `Neha-Setup-<version>.exe.blockmap`, and `latest.yml` to the same GitHub
  Release. The release must be published, not a draft or prerelease.
- Install the previous release on Windows, publish the newer release, and open
  the older app. Check both the native menu and the launcher or Spaces footer.
- Choose **Restart to Update**. Confirm that the new version starts, the Local
  Space still opens, and `<userData>/space-db-backup/` contains only the database
  files. Also verify that closing the app without choosing Restart does not run
  the installer.

Nightly packaging can set `NEHA_UPDATE_CHANNEL=nightly`; a prerelease version or
the `0.0.0` packaging placeholder is also treated as a test build. Stable release
packaging injects the workspace version.

## Older alpha data

Older desktop alphas created an Admin with a generated password and signed in
automatically. That account has no password its owner knows, so this build
archives `<userData>/space`, `computer`, and `workspace` as
`*.pre-login-<timestamp>`, removes `account.json`, and starts the new flow from
the chooser. The backup stays on disk; the old account is not automatically
signed in.

## Package for Windows

From this directory:

```sh
pnpm package:win
```

The script builds the release sidecar (`x86_64-pc-windows-gnu` on Linux,
`x86_64-pc-windows-msvc` on Windows), builds the UI, stages both under
`resources/`, and runs electron-builder NSIS. The result is
`dist/Neha-Setup-<version>.exe`; it is unsigned.

## Test

```sh
pnpm test
```

The unit tests cover startup-line parsing, Space-address validation, the saved
Space list and its first shape, the title a Space page and the shell share, the
launcher's consent and remote choices, and the update state machine: build
filtering, forward-only SemVer, check deduplication, dismissal, shutdown,
database backup, and installer ordering. The nightly Windows installer job
installs the app, captures the chooser, opens the local invitation page, and
opens a remote invitation page. Windows runtime tests cover the Local Computer
fence. A GUI session on a developer machine is still the place to inspect the
window chrome and exercise a real release-to-release update.

## Logs

The shell writes `neha-desktop.log` in Electron's per-user logs directory
(`%APPDATA%\Neha\logs` on Windows, `~/Library/Logs/Neha` on macOS,
`~/.config/Neha/logs` on Linux) and rotates it at 5 MB. The file stays on this
machine: it is never uploaded, and it can contain local paths. **Neha → Open
Logs Folder** opens it; a failed start shows the last lines with the path.
Startup stdout is not copied because it can carry an invitation secret.
