# Computers

A Computer is the machine a Bot's actions run on: a Hosted Computer the Space provides, a Local Computer a User controls, or an SSH Computer the Space reaches over SSH. Every User receives a Default Computer, and a new Bot starts on it unless its owner names another Computer. It is normally a shared Hosted Computer; on a Local Deployment that provides no Hosted Computer, the Owner's Default Computer is the machine running the Space, recorded before any daemon pairs.

This guide creates and shares Hosted Computers, adds and deletes SSH Computers, and pairs the machine that runs a Space as a Local Computer. It follows [Quick start](quickstart.md), so the Space, its Admin, a Provider, and a Chat already exist.

This guide pairs the machine that runs the Space through its local ticket, and a machine on another network, or a containerized Space on this one, through a pairing code. One machine may serve several Spaces at once. A public Space needs a public https origin and a proxy in front of it; [Deploying a Space](deploying.md) covers that.

## What you need

- A machine with the `neha` CLI installed ([Install Neha](install.md)).
- `bubblewrap` on a Linux machine that runs a process-local Hosted Computer. The Local Computer needs no sandbox package: after your consent it runs commands and file tools natively as your own user. A containerized Hosted Space uses its Workers instead. [Building and verification](building.md#a-computer-sandbox) covers the install.
- A Space the machine can reach: `http://127.0.0.1:7337` when the Space runs on the same machine, or the Space's public `https://` origin when it runs elsewhere.
- A CLI signed in to the Space for commands such as `computer list`, `computer create`, and `bot create`, and for the HTTP fallback that asks for a ticket; pairing from a startup ticket file needs no sign-in. [Quick start](quickstart.md#join-as-the-space-owner-from-the-cli) covers `neha join`.

## Pair the machine

Start the Space with `neha serve` and keep it running. A Space that has a Space Owner already prints the command that pairs this machine:

```text
Pair this PC: neha computer pair
```

Run it in another terminal:

```bash
neha computer pair
```

No pairing code is entered. The command reads the startup ticket the Space wrote under this machine's Neha configuration directory, or, when there is none, asks the Space for one with the signed-in CLI. It then asks for confirmation:

```text
Pair this Computer with the Space at http://127.0.0.1:7337? [y/N]
```

Answer `y`, and it prints the Computer and a `Next:` line that names the command to start serving this machine. If this machine already has a recorded default Local Computer, the pairing resumes it instead of creating a second one:

```text
Paired Computer <computer-id> with http://127.0.0.1:7337.
Next: run `neha computer service install --space http://127.0.0.1:7337` (or `neha computer service restart` if already installed), or `neha computer run --space http://127.0.0.1:7337`.
```

The command writes the machine's configuration and stops. Its `Next:` line is static text chosen by platform, with the Space URL filled in: on Linux it names `neha computer service install --space <url>` (or `neha computer service restart` if already installed) and `neha computer run --space <url>`; on macOS and Windows it names `neha computer run --space <url>`. Start the daemon, which connects out to the Space:

```bash
neha computer run
```

Keep that terminal open. The Space shows the Computer as online while the daemon runs, and the run prints the working directory root it serves.

A machine may serve several Spaces. Each `computer pair` adds or updates one entry in the machine's pairing file, and `neha computer run` with no `--space` serves every entry on its own channel: each Space gets its own Local Computer, its own working directory root, and its own reconnect, so one Space going away leaves the others online. Pass `--space <url or stable key>` to `computer run` to serve only that Space.

To add this computer to a Hosted Space from the desktop app, open that Space, open **Settings → Computers**, and choose **Add this computer to {space}**. Neha shows a native consent dialog, pairs this computer, and starts its Local Computer; the top card disappears and the row carries the **This computer** badge.

While Neha runs, the desktop app starts a daemon for the Local Space when its view opens and is signed in, and for every saved Hosted Space this computer was explicitly added to. It keeps them running across Space switches and never pairs a Space you did not add. Quit Neha to take this computer offline. The **Local Computer** menu and tray show read-only status, and closing the window hides Neha to the menu bar or tray with a one-time notice the first time. In the desktop launcher and Spaces menu, each Hosted Space this computer serves shows a **This computer** badge, and the Local Space row is already named This computer.

Each daemon is started with `--space <space_key>` and the `NEHA_DESKTOP_SPACE_URL` environment variable. That variable is an origin assertion, not a selector: it never changes which pairings `computer run` serves. When the run serves exactly one Space, its saved URL must have the same origin (scheme, host, and port) as the variable; otherwise the run refuses and says so. A machine paired with several Spaces must name one with `--space`; after a Local Space restarts on a new random port, the desktop updates that pairing's saved `space_url` before starting the daemon.

Physical control of a Local Computer is exclusive across every daemon of the same operating-system user/session, even when they keep pairings in different configuration directories: the desktop app's private Computer home and a CLI `NEHA_COMPUTER_HOME` still name one physical screen. A Space that takes control holds one machine-wide lock until the screen is released: `~/.cache/neha/machine-control.lock` on Unix (with the directory 0700 and the file 0600), `~/Library/Application Support/Neha/machine-control.lock` on macOS, and `%LOCALAPPDATA%\Neha\machine-control.lock` on Windows. Every Bot screen or application action holds that lock for the action's duration. When the user home is unavailable on Unix, the daemon refuses to offer physical control instead of choosing another path. While another Space owns the machine, a second control request is refused and its Bot's screen and application actions wait; the user asks for control again after the owner releases. A different `NEHA_COMPUTER_HOME` selects a different pairing table, not a different machine.

`neha computer pairings` lists the Spaces this machine serves, one per line: the stable Space key, the Space URL, the Computer id, and the working directory root. `neha computer unpair --space <url>` forgets one pairing and leaves the rest; stop `neha computer run` first, because a running daemon keeps serving the Space it loaded.

The ticket admits one pairing for one Space start and expires after 10 minutes. A Space with a Space Owner writes its startup ticket as one file per Space under the machine's Neha configuration directory, with mode 0600, which the built-in file tools do not read.

Each Space's ticket sits at `$XDG_CONFIG_HOME/neha/spaces/<space-key>/local-computer.ticket`, or `~/.config/neha/spaces/<space-key>/local-computer.ticket` when `XDG_CONFIG_HOME` is not set; on Windows it is under `%LOCALAPPDATA%\Neha\spaces`. `computer pair` scans `spaces/` and pairs the Space whose URL its ticket names; `--ticket-file` names another file. When no ticket file exists, a signed-in CLI asks the Space that saved its session for one, so only that fallback needs a signed-in CLI.

The Computer belongs to the User the ticket names: the Space Owner for a startup ticket, or the signed-in User who asked for one.

Paired Local Computers inside the supported compatibility window keep working with the features both sides support, whether the Space or the Local Computer updated first; a Local Computer outside that window must update—or wait for its Space to update—before it can connect for work. A Local Computer refuses remote updates that would downgrade it to an older release.

Run `neha computer pair` again if the ticket expired or was used, and restart the Space first if it wrote the old one. Pass `--yes` to skip the confirmation, `--space <url>` to name the Space address, and `--ticket-file <path>` to name another ticket file. A local ticket names this machine's Space, and the fallback calls only the Space that saved the CLI session. Pairing this machine with the same Space again resumes its recorded default Local Computer, so the Bots already on it keep their Home; any other paired machine keeps its own entry.

## Update a Local Computer

Open **Settings → Computers**, choose the Local Computer, and use **Update** when an update is available. The Chat's Computer panel offers the same action. The page reports each stage and says whether the update succeeded, failed, or rolled back. The owner chooses **Ask me first** or **Update automatically**; automatic updates wait until no Bot Run is active.

Automatic updates use a 60-second eligibility delay. The Space marks an update failed after 60 minutes without a new progress report; a temporary disconnect does not settle it. The Space does not retry the same failed Computer, target version, and target build automatically, while a new build can try again.

Active work wins across every Space the daemon serves: an update closes a process-wide work gate, waits for all in-flight actions, file reads and writes, Screen sessions, MCP requests, managed process requests, and permission probes, and refuses new work while it waits, downloads, or installs. Existing work is never interrupted; the gate reopens if the update fails.

A Computer that cannot replace itself explains why. Neha does not take over a package manager, a development build, an unsupported platform, or a daemon too old to receive the request. A read-only executable directory shows a copyable `neha update` command; first make Neha's directory writable and stop that Computer's daemon. The CLI also refuses while the directory remains read-only.

The command-line equivalent is:

```bash
neha update --space https://neha.example.com --check
neha update --space https://neha.example.com
```

`--space` is optional with one pairing and required with several. `--check` changes nothing. The update command refuses while any Neha daemon on this machine is running because it cannot see active Runs; it also refuses when it cannot verify that the daemon locks are clear. Stop every daemon, update, and start the daemon again. The new daemon confirms the update on its first handshake, or restores the previous executable if that fails. [Upgrade a Space](upgrading.md#local-computer) covers replacement, rollback, and the one-daemon-per-Computer-home recommendation.

Official and operator releases always require a valid signature. Official releases use Neha's built-in key; operator releases need the same `NEHA_COMPUTER_UPDATE_PUBKEY` on the Space and Computer. A Space that distributes its own build needs explicit trust on that Computer: pass `--trust-space-builds` to `neha update`, set `NEHA_COMPUTER_TRUST_SPACE_BUILDS=1` for its daemon, or set `trust_space_builds: true` on that Space's entry in `computer.json`. This trust applies only to the paired Space's digest-pinned build.

A Desktop-managed Computer updates through the Neha Desktop app on that machine. The Space refuses the request when its verified release has no usable Desktop artifact. It can ask the shell to check and download through a short-lived feed ticket bound to the expected package SHA-256, but the Computer credential never reaches the app. The shell sends the ticket only in the `Authorization` header and never logs it. The ticket is a 15-minute capability bound to the update request and an exact filename-to-SHA-256-and-size allowlist; it can be replayed within that window and is not consumed by one download. A Space-feed package becomes ready only after its SHA-256 passes. If a request reaches the shell without both bindings, the shell uses the ordinary official feed.

When the owner triggers an update from the Space—using **Update** on the Computer's page or approving a Bot's update request—a newer Desktop app verifies the signed package, stops Local Computers, backs up local Space databases, restarts safely, and reconnects automatically. The Space reports each stage and follows the update until the app reconnects on the new version, rolls back, or fails. If Neha was hidden in the menu bar or tray before the restart, it returns hidden there. An older Desktop build only pre-downloads the update and needs the owner to choose **Restart to Update** from the menu bar or tray on that computer; the Space reports the request as `handed_off` (a Bot update call reports `desktop_handoff`), restores the Computer's normal update status, and keeps the last Installing progress with a note to check the Desktop app. This is not a failed update and does not enter Auto cooldown. If the install folder needs administrator permission, or macOS runs the app from a read-only volume, the update stays ready and asks the owner to choose **Restart to Update** from the menu bar or tray on that computer; the Space reports the failure. Do not update a Desktop-managed Computer by launching a desktop installer (`Neha-Setup-<version>.exe`, `.dmg`, or `.pkg`) from a shell or PowerShell, or by killing `Neha.exe`: update through the Space or the Desktop app instead so signature verification, clean shutdown, database backup, and automatic restart still run.

## Run a Linux server as a Local Computer service

A headless Linux server joins a Space as a Local Computer when the Space can
reach it outbound but the server has no desktop session. The same machine may
also be a Local Computer for a Space elsewhere; the daemon dials the Space, so
no inbound port or public SSH listener is required.

Install the CLI once, as the account that will serve the Computer. Use the
prebuilt Linux archive (`linux-x86_64` or `linux-aarch64`) from the release, or
build a checkout:

```bash
# Prebuilt archive: extract it and install the binary it contains.
sudo install -m 0755 neha /usr/local/bin/neha

# Or from a checkout (installs the binary and the browser client):
python3 scripts/install.py --prefix /usr/local

```

`neha computer run` is a foreground process. Pair and install the user systemd
service in one step as that account, with the same `NEHA_COMPUTER_HOME` the
service will use; pairing needs the Space owner's approval or a startup ticket:

```bash
neha computer pair --space https://neha.example.com --install-service
```

Or run pairing and service installation separately:

```bash
neha computer pair --space https://neha.example.com
neha computer service install
```

`install` writes `~/.config/systemd/user/neha-computer.service`, reloads the
user manager, enables the unit, and starts or restarts it. It is idempotent:
run it again after upgrading the binary or changing `--space` or `--working-dir`.
The unit pins the configuration directory the install validated, so the
service reads the same pairing even when systemd's environment differs from
your shell. Manage it with `neha computer service status [--json]`,
`restart`, `start`, `stop`, and `uninstall`. `status` prints the unit path,
whether it is installed, its active and enabled state, and a short recent
summary; `--json` is stable for scripts and Agents.

An absolute `XDG_CONFIG_HOME` moves the unit to
`$XDG_CONFIG_HOME/systemd/user/neha-computer.service`; your systemd user
manager must have been started with that same `XDG_CONFIG_HOME` (as a normal
desktop or login session does) to load it.

The user unit stays up after you log out when lingering is enabled; `install`
prints a tip such as `sudo loginctl enable-linger $USER` when it is not. For a
machine-wide unit, run the install with `sudo`:

```bash
sudo /usr/local/bin/neha computer service install --system --space https://neha.example.com
```

The system unit lives at `/etc/systemd/system/neha-computer.service` and runs
as the account that invoked `sudo` (never root). A `--system` install (or any
install run as root) never creates a missing `--working-dir` directory as root:
create it as the account that runs the service first, for example
`sudo -u ada mkdir -p /srv/neha-workspace`, and keep it writable by that
account. A user install run as your own account creates a missing
`--working-dir` only after validation passes. `uninstall`, `start`, `stop`,
`restart`, and `status --json` take the same `--system` flag. `uninstall` also
removes a unit file that systemd reports as not loaded, so an orphaned unit
can be cleaned up. A deployment that keeps the pairing under a dedicated
`NEHA_COMPUTER_HOME` must pass that same value to pairing and to the `sudo`
install, for example
`sudo env NEHA_COMPUTER_HOME=/var/lib/neha-computer /usr/local/bin/neha computer
service install --system --space https://neha.example.com`; the unit pins it.
If the install lacks permission to write the unit or talk to systemd, the
error names `sudo` or suggests omitting `--system`.

`neha computer service` is Linux-only. On macOS and Windows, use the desktop
app or run `neha computer run` in the foreground.

A unit that runs `neha computer run` must not run `neha computer pair` as well;
pairing is a one-time interactive step.

Linux without a desktop still has no screen, application, or browser tools. A
Wayland desktop needs a running `xdg-desktop-portal` with ScreenCast and
PipeWire or the Screenshot interface for viewing. Control additionally needs
ScreenCast and RemoteDesktop. The daemon offers
control only when its owner opts in with `NEHA_WAYLAND_UNFENCED_CONTROL=1`; an
X11 desktop uses the display named by `DISPLAY`. File and shell tools work; the
Bot's shell runs natively as the account that serves the Computer. A server
that already runs an SSH daemon may use an
[SSH Computer](#add-an-ssh-computer) instead; that path installs nothing on the
host and does not need the daemon.

## Pair over encrypted direct access

A Local Space started with `neha serve --direct` can pair a Remote Local
Computer without a web address. On the Space's computer, generate a
`computer_pair` code under **Add your own computer → Pair via command line**
or with:

```bash
neha computer pair-token --direct
```

On the computer you want to add, run

```bash
neha computer pair --connect --working-dir <directory>
```

and paste the `neha-connect/1:…` code (or a link carrying it in `#p2p=`).
`--connect-stdin` reads the same code from standard input. No `--space` is
needed; the code names the Space's endpoint, its LAN hints, and any relay.
The pairing uses the Space's `neha-computer/1` stream and stores a stable
`https://<slug>.p2p.neha.invalid` address with the direct target beside the
machine credential. `neha computer run` starts a private local bridge for each
direct pairing and sends its traffic through that stream; revoking the
Computer or cancelling its session removes the `p2p_peers` row and closes the
live connection. Old one-time pairing-token pairings continue to work.

## Pair another machine

Open **Settings → Computers**. If the page offers **My computers** and **Hosted Computers**, choose **My computers**. Select **Add your own computer** on a phone or **+** on a wide screen. Check the Space name.

On the laptop or desktop you want to add, open the same Space in Neha Desktop and choose **Settings → Computers → Add this computer**. **Install and sign in** on your phone shows the download and how to connect to this Space. Confirm the address and working directory on the computer itself. If the background service fails to start after pairing, leave Neha Desktop open. It retries the saved connection; you do not need to add the computer again.

For a machine with a terminal, choose **Pair via command line**. A Space with an HTTPS address shows the command to get a short code. On Linux with systemd, select the background service before copying to include `--install-service`. If this Space has no reachable address, use [direct access](#pair-over-encrypted-direct-access) or enter a code you already have. The browser's loopback address would point at the wrong machine.

If the Space has an HTTPS address, you can instead choose **Use a one-time token** and generate a token. On the target computer run:

```bash
neha computer pair --connect --space https://neha.example.com
```

Paste the token only at the prompt. For scripts, `--connect-stdin` reads it from one line of standard input. The token belongs to the signed-in User who generated it, works once, and expires after ten minutes. Generate a fresh one if it expires.

A signed-in CLI can mint the same token with `neha computer pair-token`; add `--name <label>` to preset the new Computer's name, or `--json` for the token and its lifetime. A pairing started with `--connect` or `--connect-stdin` keeps a pending request under the machine's Neha configuration directory: if the network drops before the Space answers, run the same command again with the same token and it finishes the same pairing. A refused or expired token clears that pending request, so generate a new token and start again. An unused token lives only in the Space's memory: restarting the Space forgets it, while a machine that already paired and is retrying a lost answer is still matched by its saved credential.

For the default short-code method, run this on the computer you want to add:

```bash
neha computer pair --space https://neha.example.com
```

The command shows the Space and, after confirmation, a pairing code:

```text
To pair this Computer, sign in to https://neha.example.com and enter code 7K3M-9Q2X (expires in 15 minutes).
Waiting for approval...
```

Enter the code in Settings and choose **Add computer**. This opens the Computer's details without granting any existing Bot access. On an offline Computer, open Neha Desktop or expand **Using the command line** for the start commands. Use **Choose a Bot** to grant access. To revoke it, expand that Bot’s row and confirm **Revoke access**. If this is the first Computer a new Member needs for their Primary Bot, Neha can still start there as its Home Computer.

Alternatively, `neha computer add <code>` or approving your Primary Bot's request to claim the code in Chat grants an existing Primary Bot access as part of pairing. The machine polls the Space and saves the pairing, then prints:

```text
Paired Computer <computer-id> with https://neha.example.com.
```

The Computer belongs to the User who entered the code. The code is shown as `XXXX-XXXX`, expires after fifteen minutes, and can be entered with or without the dash. A Space on another machine must use a public https origin for this path; a remote `http://` origin is refused before any secret leaves the machine. A local ticket is never used, and no saved session token is sent to that origin.

The same code flow serves a containerized Hosted Space on this machine. A Space in a container or behind Caddy is reached through its proxy, so the request does not arrive from loopback and the Space's local-ticket route refuses it. Pass `--pairing-code` to choose the code flow even though the URL looks local:

```bash
neha computer pair --space https://localhost --pairing-code
```

Use the flag for `https://*.localhost` and `http://127.0.0.1:<port>` too when they front a containerized Space; it changes no trust, because the Space still asks a signed-in User to approve the printed code. [Run a Space in containers](container.md) covers the deployment.

This path prints the same `Next:` line as [Pair the machine](#pair-the-machine), naming the command that starts serving this machine on its platform. Start the daemon with `neha computer run` after the pairing. It connects to the Space's public origin over `wss://`, and the Space gives a Bot's shell commands that same origin, so `neha file get`, `neha file put`, and `neha chat send --file` work from the Bot's machine.

Run `neha computer pair --space <origin>` again if the code expired, or approve a fresh code from another client. A used or expired code answers no poll.

The machine keeps its pairings in one protected configuration file, `~/.config/neha/computer.json`, with mode 0600. `$XDG_CONFIG_HOME/neha` replaces that directory when `XDG_CONFIG_HOME` is set, and `NEHA_COMPUTER_HOME` replaces both. The file holds one entry per paired Space (its stable key, URL, Computer id, token, and working directory root). A new pairing defaults the Local Space's root to `~/.neha/local` and any other Space's root to `~/.neha/<space-slug>` (Windows `%USERPROFILE%\.neha\local` and `%USERPROFILE%\.neha\<space-slug>`); pass `--working-dir <directory>` to `computer pair` to choose another. Two Spaces may not share a working directory root or nest one inside the other, and no root may be inside the configuration directory; pairing and `computer run` refuse such a layout.

## Revoke a machine

In **Settings → Computers**, each row names the Computer with its kind and sharing — for example "Hosted Computer · My Bots share it", "Local Computer · One Bot only", or "SSH Computer · My Bots share it" — so the type is visible before you open it. Open a Computer to see its permissions, working directory, and the Bots that use it. A paired machine stays in the list while offline. When names match, the short suffix identifies the machine; choose **Rename**, where offered, to change the Computer's name on the Space, and every client sees the new name.

Choose **Remove from {space}** or run `neha computer revoke <computer-id>` as its owner. The confirmation states that the connection ends and any Bot that ran on the computer needs another computer; when Bots still run on it, the confirmation names them and says to move them to another computer before their computer actions work again. This applies to a machine paired to a Hosted Space, or a second Local Computer the owner added. The Local Space's own machine is its execution environment and has no Remove action. The machine leaves the Computers list and can no longer be selected for a new Bot or grant. Its daemon drops that Space's connection and stops retrying when its next reconnect is refused. The daemon keeps serving the machine's other Spaces. Existing Bots keep chatting, but tools on that machine answer offline, and each such Bot's settings page shows a warning with a way to move it; [Moving a Bot](#moving-a-bot) covers it.

Revocation is not deletion. The Computer record, its working directory, and Bot assignments remain; `neha computer list` still includes the offline record. To withdraw an existing additional grant, open the Bot's **Tools & permissions → Run Computer**. A saved approval rule does not grant access to a Computer by itself. If the selected Computer loses its pairing or the Bot loses access while you are writing a rule, choose a target again before saving.

An older Neha kept its pairing in `~/.neha/computer.json` and its working directories in `~/Neha`. While that file exists, `computer pair` and `computer run` refuse; the old file and the old working directories are not read or moved. Delete the old file, or move it into storage that the machine's Bots cannot read, then pair again; the old working directories stay where they are. Storage outside the machine is the safe place for a copy.

The old file may still hold a valid credential. Renaming it in place does not hide it from the machine's Bots, so keep any copy private.

Re-pairing this machine's recorded default Local Computer resumes it, so its Bots stay where they are. Re-pairing any other record adds a new Computer; the Bots on the old one stay bound to it, and their directories and queued work stay there. Move a Bot to the new Computer with `neha bot move`; [Moving a Bot](#moving-a-bot) covers the details.

## Create a Bot on a Computer

List the Computers you own:

```bash
neha computer list
```

Each line gives one Computer's id, name, kind, sharing, state, and working directory. The kind is `local` for a paired machine and `hosted` for one the Space runs; the sharing is `shared` when any of the owner's Bots may use the Computer and `exclusive` when it is limited to one Bot:

```text
<computer-id>  Space Computer    hosted  shared  online  $NEHA_HOME/spaces/<space_id>/workspaces/<computer-id>
<computer-id>  Computer          local   shared  offline  ~/.neha/local
```

Every User owns a Default Computer. On a Space that can provide Hosted Computers it is the shared Hosted Computer named `Space Computer`; it appears in the list once the Space has created it, which happens the first time a Bot needs one. On a worker-backed Space, open **Default Computer** in **Settings → Computers** to wake or stop it. **Settings → Computers → Hosted Computers** shows it in the Admin's Hosted Computers list.

When a Local Deployment can provide no Hosted Computer, the Owner's Default Computer is a Local Computer recorded the first time Neha is offered. The desktop app starts and pairs this machine whenever its Local Space opens, without a `neha` command on `PATH`; there is no separate Connect or Stop step. A new Local Computer starts at Ask once, so the first action there asks in the Bot's Chat, where the owner can choose **Only {Bot}** for that Bot or **Allow all Bots on {Computer}**; the working directory is in **Settings → Computers**, as [the execution policy](#the-execution-policy) describes. The Bot's Chat works before the daemon connects, and Computer tools answer offline only until it does.

Put your Local Computer's id from the list above in `COMPUTER_ID`, and create a Bot on it:

```bash
COMPUTER_ID="<the id of your Local Computer>"
neha bot create Runner --computer "$COMPUTER_ID"
RUNNER_ID=$(neha bot list | awk '$2 == "Runner" {print $1; exit}')
```

`--computer` takes `local`, `hosted`, or a Computer id:

| Value | What happens |
| --- | --- |
| `local` | The owner's Local Computer; with several, the earliest one recorded, which may be an old or offline machine |
| `hosted` | A new exclusive Hosted Computer for this Bot |
| A Computer id | The Computer with that id that the owner owns; a shared Computer takes another Bot, and an exclusive one that already has a Bot is refused |

A Local Computer's working directory column shows the path the Space knows for it. `neha bot show` prints the Bot's own folder as `Working directory:` (`<workspace>/<bot-folder>`) when the Computer records a root; a Hosted Computer's is `$NEHA_HOME/spaces/<space_id>/workspaces/<computer-id>/<bot-folder>`. The root that `neha computer run` prints as `Working directory:` is the one its actions use on a Local Computer.

Without `--computer`, a new Bot starts on its owner's Default Computer. `--computer hosted` creates a new exclusive Hosted Computer for this Bot. `--computer local` names your paired Local Computer, and a Computer id names any Computer you own.

Each Bot on a Local or Hosted Computer gets a folder inside the Computer's working directory, named from the Bot's name when the Bot is created and locked against renaming and moving. A name conflict or reserved name adds a four-character short ID suffix. A Local Computer has one working directory root, set in **Settings → Computers** or with `neha computer update <computer-id> --working-dir <path>`. [Working directory](#working-directory) covers validation, the layout, and what happens when the folder is missing.

Ask the Bot to work and check where the work ran:

```bash
neha chat send --bot "$RUNNER_ID" "pwd; echo hi > a.txt"
```

The first action on this Local Computer follows its execution policy. A new machine starts at Ask once, so the Bot waits once until you answer; choose **Only {Bot}** to allow that Bot there, or **Allow all Bots on {Computer}** to set the machine's policy to Run directly. A desktop Local Space asks on that first action in Chat instead of at startup. A Bot moved to another Local Computer follows that machine's policy in turn. [Approvals](approvals.md) covers the card and the commands.

## The Hosted Computer

A Hosted Computer needs no machine of yours: it runs on the Space's machine. Every User receives a Default Computer; on a Space that can provide Hosted Computers it is the shared Hosted Computer they own by default. The Space creates it the first time a Bot needs one, and a new Bot starts on it unless its owner names another Computer. The Default Computer is shared across its owner's Bots on a Hosted Computer.

A Local Space and a desktop deployment run a Hosted Computer inside the Space process, fenced by `bubblewrap`. A containerized Hosted Space runs each Hosted Computer in a Worker instead; [Run a Space in containers](container.md) covers that deployment. The user-visible contract is the same: one Computer, one working directory, and a channel that connects out to the Space.

The owner creates more Hosted Computers with `neha computer create`:

```bash
neha computer create --name staging
neha computer create --name team --shared
```

A new Hosted Computer is exclusive unless `--shared` says otherwise, so it accepts one Bot; `--exclusive` names that default explicitly. `neha computer update <computer-id> --shared` makes an exclusive Computer shared, and `--exclusive` keeps it to one Bot; the change to exclusive is refused while more than one Bot uses it. In **Settings → Computers**, the menu of a Hosted Computer you created offers **Share with my Bots** while it is exclusive, and **Make exclusive (one Bot only)** while it is shared and holds at most one Bot. The Default Computer stays shared, and a Local Computer is always shared.

In a process-local Hosted Computer, the shell runs in a `bubblewrap` sandbox built from an empty root, with the machine's system directories mounted read-only. In a Worker, the container is the fence: the shell starts in the container, with no nested sandbox, and the Worker's root filesystem is read-only.

Either way the Computer's working directory root is where files persist, and the run starts in the Bot's own folder inside it, which is `HOME`. Bots on the same Hosted Computer can reach each other's folders. A process-local Hosted Computer has its own process list, `/dev`, `/proc`, a fresh `/tmp`, and `/dev/shm`; a Worker has its own `/tmp` tmpfs and no nested process namespace beyond the container.

A shared Hosted Computer keeps a `shared` folder beside the Bot folders. Put files other Bots on the same Computer should use there, and every Bot's prompt names `../shared` for that purpose.

A process-local Hosted Computer ends with the Space process. It cannot see the Space's record, its secrets, its File store, or another Computer's working directory. Its network is the machine's, so it reaches the Space's loopback. A Worker also cannot see the record, secrets, File store, or another Computer's working directory; it reaches the Space over the deployment's private network.

In a process-local Hosted Computer the folder holding the `neha` binary is mounted read-only at `/opt/neha-cli` and added to `PATH`, so `neha file get`, `neha file put`, and `neha chat send --file` work in the shell. A worker image provides the same commands at `/usr/local/bin/neha` — a link to its `neha-worker` binary, which serves `guide`, `file get`, `file put`, `chat send --file`, `page save`, `board read`, `task list`, `task get`, and `thread read` for a Bot's shell — and automatically appends user-space toolchain `bin` directories under the Bot's `$HOME` (such as `$HOME/.local/bin`, `$HOME/.opencode/bin`, `$HOME/.pi/agent/bin`, `$HOME/.cargo/bin`, and `$HOME/.bun/bin`) to `PATH`; the Space gives the worker's shell an internal Space address and the public `Host` it needs. The deployment sets those two values on the Space; neither is exposed to a client. [Send and receive Files](files.md#let-the-bot-take-and-deliver) covers them.

A Hosted Computer keeps its working directory in the Space's home, and each Bot works in a folder of its own inside it:

```text
$NEHA_HOME/spaces/<space_id>/workspaces/<computer-id>/<bot-folder>
```

Each Bot gets a folder named from its name at creation, locked against renaming and moving. The Space creates that folder when the Bot first works there. A Space restart keeps the root and the folders, and no command is needed. A process-local Hosted Computer is not an independent image: the system directories are the machine's and read-only, so a system package cannot be installed.

A worker-backed Hosted Computer uses the worker image's operating system. It carries `curl`, `git`, `jq`, `unzip`, `file`, `sqlite3`, `rg`, `pdftotext` and `pdftoppm` with `poppler-data`, `python3` with python-docx, python-pptx 1.0.2, openpyxl, pandas, pypdf, reportlab, Pillow, and matplotlib, `pandoc`, LibreOffice `soffice` (headless Writer, Impress, and Calc), `uv`, `node` with `npm` and `pnpm`, `himalaya`, `gh` (the GitHub CLI), and `fonts-noto-cjk` with the TrueType `WenQuanYi Zen Hei` font. The working directory is writable and the system is not, so a package the image does not install cannot be installed either. A worker-backed Hosted Computer has a Screen and a browser of its own, which its User can watch and take control of ([Screen](screen.md)); a process-local one has neither. The browser also exposes a semantic channel inside the Worker over an inherited private DevTools pipe (fd 3/4, no TCP port) for the Bot's browser tools: it navigates http(s) pages, reads bounded text snapshots with control refs, and acts on them while you can still watch and take control of the same visible browser; a Vault secret fill is permitted on the HTTPS origin captured by the latest snapshot, or on a non-card `http://` page after a one-time unencrypted-page Approval that pins the exact origin, and it is not bound to the saved entry's login site. Payment cards stay HTTPS-only. While you watch, the Chat's Screen panel names the Bot's current screen action and offers a workbench for the Computer's Processes and the Chat's Files; [Screen](screen.md) covers both. A Vault entry reaches a Bot's shell and skill scripts on a Hosted Computer, and the file tools receive no Vault value.

In a Cluster deployment with S3 storage and `NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS` greater than 0, a Hosted Computer that stays unused for the archive window has its working directory archived and its volume released. The next wake restores the working directory before the Worker starts. The Computer shows the starting state while it restores, and a client that knows the restore state says that it is restoring the working directory. Docker and Compose Supervisors do not implement archive or restore.

A deployment may cap how many Hosted Workers run at once (`NEHA_MAX_ACTIVE_WORKERS`). When capacity is tight, the Supervisor reports the pressure and queues new wakes; the Space uses that pressure signal to sleep hot-idle Workers — never one with a running task, a watched Screen, or an active background process. A queued wake waits behind an active slot and keeps its place; a Chat shows the ordinary waking state for the first five seconds, then says it is waiting to wake the Computer and offers a plain hint: you can keep chatting while it starts, and work that needs the Computer continues once it is ready. You can also open the Bot's settings to change the Bot's Computer to one of your Local Computers, or add a Local Computer in Settings on desktop. Opening those settings does not cancel the queued wake; only stopping the work does. Work never moves between a Hosted and a Local Computer on its own, and unattended work (Automations and Watchers) never starts ahead of interactive work. When the queue is full, the Chat says the Hosted Computer is busy and offers to try again.

`neha computer reset <computer-id>` clears every Bot's folder in the Computer's working directory: every file and folder inside the root is deleted, and the working directory root stays. Only the Computer's owner can reset it, and only a Hosted Computer is reset.

A run that is queued, running, or waiting refuses the reset with a conflict until it ends. A second reset of an empty working directory succeeds, and a reset restores no file.

A process-local Hosted Computer needs `bubblewrap` on the Space machine. Where it cannot start the sandbox, `bot create` and `computer create` fail and name `--computer local` as the alternative; they do not fall back. A containerized Hosted Space does not need `bubblewrap` in the Space image; its Worker is the boundary. The Space also refuses a Hosted Computer when `NEHA_HOME` would be inside a read-only system directory or the CLI directory, and when the working directory path uses a symlink. A Bot's directory that holds a hard link, a symlink, or a special file fails its run until the Computer is reset.

## Add an SSH Computer

An SSH Computer is a host you hold an account on. The Space signs in to it over SSH itself, installs nothing there, and runs each action with that account's own rights and no Neha file fence.

An SSH Computer has no Screen and no working directory. It can be a Bot's Home Computer or a Computer Grant's target, and its own execution policy is **Ask every time** by default or **Run directly**; there is no Ask once tier. Under Ask every time a writable one asks before every action that executes or writes there, while Run directly runs them without a card for the owner's watched solo work or own clean Automations. Changing its host, port, user, or host key returns the policy to Ask every time. A read-only one refuses every action that runs or writes, and still reads and lists files. An SSH read makes the Run externally tainted, so under Auto review a later write is still reviewed.

An SSH Computer is not a Vault entry. A Vault `ssh` entry stores a credential a Bot's shell or skill script uses, while an SSH Computer is a machine the Space reaches on its own. [Vault](vault.md#templates) covers the entry. The Space can also import an SSH Computer's credential from a Vault `ssh` entry: a one-off entry you fill in a secure form for the current Run, or a saved entry you share with the Bot. The credential stays sealed in the Space's SSH storage. A one-off entry is destroyed after the Computer is created or when the Run ends, while a saved entry stays in your Vault.

The host must be reachable from the Space. Where the Deployment refuses private endpoints, name a public address or one the Operator allowlisted; a private host needs a Local Computer on its network instead.

A Deployment that delegates tenant egress to an HTTP proxy refuses SSH Computers, because an SSH connection cannot use that proxy.

Your Primary Bot can add an SSH Computer from Chat. It opens a one-off secure form for the credential, then shows an Approval card naming the target host and the real host-key fingerprint it probed without the credential. After you approve, the Bot signs in with the sealed credential and creates the Computer. A deployment that refuses private endpoints or routes egress through a proxy refuses before any card appears. The Bot never asks you to paste a private key or password in Chat.

In **Settings → Computers**, choose **Add your own computer** or **+**, then **Connect over SSH**:

1. Enter a name for the Computer, then the host, port, and sign-in user, and choose **Check host**. The form shows the host key's SHA-256 fingerprint and the sign-in methods the host offers. The browser form starts the new Computer exclusive to one Bot; `neha computer ssh add` starts it shared.
2. Compare the fingerprint with the host's own key, then confirm it. No credential is sent before this step.
3. Enter a private key and its passphrase, or a password, then choose **Test sign-in**. **Add SSH Computer** becomes available once the sign-in and the SFTP connection both work.

The form takes an optional default remote directory for relative paths. It must be an absolute path such as `/srv/app`; leave it empty to use the login directory.

Editing an SSH Computer keeps the stored credential when the new credential is blank. A change of host or port asks you to confirm the new host key first, and changing the host, port, user, or host key returns its execution policy to Ask every time.

Mark the Computer read-only to refuse `shell`, `write_file`, `run_skill_script`, and a write by `transfer_file` before any card. A read-only SSH Computer still reads and lists files. [Approvals](approvals.md#when-a-bot-asks) covers the card a writable one shows.

Open the Computer in **Settings → Computers** to rename it, change its sharing (**Share with my Bots** or **Make exclusive (one Bot only)** in its menu; exclusive takes effect only while at most one Bot uses it), or delete it when no Bot lives there. The Space refuses deletion while a Grant or a Run still uses the Computer, and the confirmation says the stored credential goes with it.

The CLI creates and changes the same Computer:

```bash
neha computer ssh probe ada@example.com
neha computer ssh add ada@example.com --name prod --working-dir /srv/app
neha computer ssh update <computer-id> --read-only on
neha computer delete <computer-id>
```

`neha computer ssh probe` checks a host without recording it, and prints the host key fingerprint and the sign-in methods. `neha computer ssh add` records the Computer only after it tests the host key and the credential.

`--fingerprint SHA256:...` answers the trust prompt for a script. `neha computer ssh update` changes one field per option, and a new host or port needs the new fingerprint. `neha computer delete` removes the Computer and its sealed credential.

An SSH Computer is shared by default, and `--exclusive` keeps it to one Bot.

The Space seals the credential in its own storage: no client shows it again and no Bot reads it. Deleting the Computer removes the credential, and so does the owner leaving the Space. A User may own at most 20 SSH Computers.

### Upgrade an SSH Computer to a Local Computer

An SSH Computer runs its actions over SSH with no Neha installed on the host. Upgrading it installs Neha on that server as the account that signs in, pairs it as a Local Computer, and installs its user service, so from then on the server dials this Space outbound. It needs a writable SSH Computer (not read-only) whose host is Linux on `x86_64` or `aarch64`, with `curl` or `wget`, `sha256sum` or `shasum`, and a systemd user manager that can enable lingering for the account. It also needs a Space the server can reach at its public origin or, when the Space runs on the same machine, at its loopback address. Every command runs over the existing SSH connection, and nothing on the server needs root unless `loginctl enable-linger` itself requires an administrator.

Run the upgrade in the CLI:

```bash
neha computer ssh upgrade <computer-id>
```

The command prints its plan and asks for confirmation; pass `--yes` for a script. Without a terminal and without `--yes` it refuses and says so. The Space runs the upgrade as a background job, and the CLI prints each step as it starts:

1. **probe**: check the host runs Linux (`uname -s`) on `x86_64` or `aarch64` (`uname -m`) and read its home directory (`$HOME`). A host running another system or an unsupported architecture fails here with the system or architecture it found named.
2. **download**: fetch `neha-v<version>-linux-<arch>.tar.gz` and its `.sha256` file into a staging directory under `~/.cache/neha-upgrade-<job>`, verify the archive against the digest in the `.sha256` file, and extract it. A missing download tool, a failed download, a malformed checksum file, or a digest mismatch stops the upgrade before anything is installed or paired. The default release base is `https://github.com/suraciii/neha/releases/download/v<version>`, pinned to the version this Space was built with; pass `--release-base <url>` to use a mirror instead. The archive is downloaded from `<url>/neha-v<version>-linux-<arch>.tar.gz` and its checksum from that URL plus `.sha256`; the base must be an `http` or `https` URL with no user name, password, query, or fragment.
3. **install**: copy the archive's `neha` binary to `~/.local/bin/neha`, creating the directory and moving the executable into place atomically, without root.
4. **pair**: mint a ten-minute, single-use pairing token for you with the SSH Computer's name as the new Local Computer's preset name, and run `~/.local/bin/neha computer pair --space <space-url> --connect-stdin --install-service --yes` on the server. The token is written to that command's standard input only; it never appears in its arguments, its environment, a log line, or a result. After the service starts, the Space tries `loginctl enable-linger <user>` and checks that lingering is on, so the user service keeps running after the SSH session ends. If lingering is still off, the step fails with the new Computer's identifier and a fallback instead of reporting a success that stops minutes later.
5. **wait**: wait up to 60 seconds for the new Local Computer to come online in this Space.

On success the command prints the new Local Computer's identifier. The original SSH Computer is never deleted: it stays in **Settings → Computers** with its stored credential, and you can remove it yourself once the new Local Computer works. Move or recreate your Bots on the new Computer as needed; their folders and Bot assignments on the old SSH Computer are not moved.

On failure the command exits non-zero, names the failed step, and prints the Space's error with a manual fallback. The fallback never contains the pairing token; to finish by hand, mint a fresh token from **Pair via command line → Use a one-time token** (or `neha computer pair-token`), download and verify the release, install the binary to `~/.local/bin/neha`, and run `neha computer pair --space <space-url> --connect --install-service` on the server, pasting the token at the prompt. If pairing succeeded and the new Local Computer was created but its user service could not persist, the fallback names the new Computer and suggests `sudo loginctl enable-linger <user>` when the account cannot enable it itself, then `neha computer service install --space <space-url>` or running `neha computer run --space <space-url>` in the foreground. A read-only SSH Computer is refused before any command runs; turn read-only off first to upgrade it.

The same job is the HTTP API the Settings page uses: `POST /api/computers/{computer}/ssh-upgrade` with `{"confirm": true, "release_base": "<optional url>"}` returns `202 {"job": "<id>"}` to the Computer's owner, and `GET /api/computers/{computer}/ssh-upgrade/{job}` returns `{"state": "running|succeeded|failed", "step": "probe|download|install|pair|wait|done", "completed": [...], "computer": "<new id>", "error": "...", "manual_command": "..."}` with the optional fields present only when they apply. One upgrade runs at a time per SSH Computer (a second start answers `409`); the job stops if the Space closes, and its status is kept for ten minutes after it finishes.

On a writable SSH Computer's page in **Settings → Computers**, **Upgrade to Local Computer** installs Neha on the machine and pairs it as a Local Computer. The confirmation card names the steps — check the system, download and verify Neha, install it, pair the machine, and wait for it to come online — and keeps **Cancel** on the left; its **Download source (optional)** fold accepts a mirror on your own network, and an empty value downloads from the official address. Nothing is sent until you confirm. The page then shows each step as the Space reports it, and a failure shows the error with a copyable manual command while the SSH Computer stays unchanged. When the upgrade succeeds, the new Local Computer's page opens and a note says the SSH Computer stays in the list; remove it yourself when you no longer need it. A read-only SSH Computer shows why it cannot be upgraded instead of the entry, and a machine that is not Linux (`x86_64` or `aarch64`) fails at the check-the-system step with the reason.

## Run Hosted Computers in local containers

A Local Space can run its Hosted Computers in containers on the same machine instead of inside the Space process. The Computer keeps the same record, working directory, channel, and Screen contract; the container becomes the isolation boundary, so the Bot gets its own operating system and browser without seeing the machine's files. This is the `Worker` runtime of a containerized Hosted Deployment, driven by the local `neha supervisor` process instead of a deployment's Supervisor container.

It needs a Docker-compatible engine: Docker Engine on Linux, or Docker Desktop, OrbStack, Colima, or Rancher Desktop on macOS. The engine must offer Docker API 1.45 or newer (Engine 26.0). `neha supervisor` uses `DOCKER_HOST` when it is set; otherwise it probes `/var/run/docker.sock`, `~/.orbstack/run/docker.sock`, `~/.colima/default/docker.sock`, and `~/.rd/docker.sock` in that order. If no endpoint answers, or the daemon is older than API 1.45, it prints an actionable error and exits with status 2; it never starts a partial backend, and the Local Space keeps its process-local Hosted Computers.

The desktop app does not bundle or start a Docker Supervisor. For isolated, worker-backed Hosted Computers, prefer deploying a Hosted Space with `deploy/compose.yml` or Kubernetes; if you want to attach a local Supervisor to a CLI `neha serve` Local Space by hand, follow the steps below.

### Start the Supervisor

Generate one long random token and share it with the Space. Keep it out of shell history where you can; the desktop app passes it to the Supervisor in `NEHA_SUPERVISOR_TOKEN`, never on the command line, because another local account can read a process's arguments:

```bash
export NEHA_SUPERVISOR_TOKEN="$(openssl rand -hex 32)"
neha supervisor
```

The command prints two lines; a desktop launcher parses both:

```text
supervisor: listening on http://127.0.0.1:8787
supervisor: bridge listening on http://127.0.0.1:8790
```

The control API binds `127.0.0.1` only. The bridge binds `127.0.0.1` on macOS, and the Docker bridge network's live gateway on Linux, where a Worker reaches it as `host.docker.internal`. `--bridge-bind` is checked against the platform: any loopback address on macOS and Windows, and only the actual network gateway on Linux. Another address — a wildcard, a public address, or another private LAN address — is a startup refusal, because the bridge forwards a token and must not become reachable from the network; on Linux a network that reports no usable gateway (or a wildcard one) is refused for the same reason. `--image` (or `NEHA_WORKER_IMAGE`) selects the Worker image, as a tag (`neha-worker:2026.12.1`) or a digest (`neha-worker@sha256:...`); the default is `ghcr.io/suraciii/neha-worker:<version>` for this CLI's version.

The first time a Computer needs its Worker, the Supervisor inspects the image and pulls it when it is absent. That is the only network access the local Supervisor makes besides the Docker API: the machine needs a route to the registry (GHCR by default) and enough disk for the image, which several Computers share. A pull is confirmed by inspecting the image again: a pull that fails, or one the engine still does not hold, answers the Computer with `502` and a readable reason, and creates no container (and no working directory volume); the next attempt retries the pull. The container is created from the image id that inspection reported, not from the requested tag, so a tag that moves between the pull and the create cannot run an image the Supervisor did not verify.

### Point the Space at it

Start the Space with the Supervisor's address, token, and the origin a container uses for the bridge:

```bash
export NEHA_WORKER_SUPERVISOR_URL=http://127.0.0.1:8787
export NEHA_WORKER_SUPERVISOR_TOKEN="$NEHA_SUPERVISOR_TOKEN"
export NEHA_BOT_SPACE_URL=http://host.docker.internal:8790
neha serve
```

`neha serve` prints its browser origin (for example `http://neha-<id>.localhost:<space_port>`). Register that authority once, after the Space is listening:

```bash
curl -fsS -X PUT http://127.0.0.1:8787/v1/local-space \
  -H "Authorization: Bearer $NEHA_SUPERVISOR_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"url":"http://host.docker.internal:8790","host":"neha-<id>.localhost:<space_port>"}'
```

Until the registration arrives, `POST /v1/workers` answers `503` with `Retry-After: 1`, and the Space retries on its own. A new Bot then lands on a Worker-backed Hosted Computer. `neha computer reset` clears the Computer's working directory volume; the Worker stays stopped until the next Run or Wake. A Local Space that names no Supervisor keeps process-local Hosted Computers.

Running the Supervisor changes where a Hosted Computer's actions run. It is not a pairing path: a Local Computer still pairs through the local ticket or `--pairing-code`, and the Supervisor never grants a container a Computer credential.

### What a Worker can reach

- The only mount is the Computer's own Docker named volume at `/workspace`. The Supervisor never mounts the machine's home directory, the Space's data directory, the Docker socket, or another Computer's working directory.
- The root filesystem is read-only, `/tmp` is a non-executable tmpfs, every Linux capability is dropped, `no-new-privileges` is set, the Worker has no network port, and it does not restart by itself. Each Worker gets 2 vCPUs, 2 GiB of memory, 2048 processes and threads, and a 256 MiB `/dev/shm`; see the settings table below.
- The bridge forwards only the routes a Worker channel and the Bot CLI need: `/api/computer/socket`, `/api/computer/screen`, `/api/socket`, `/api/chats/*/files`, `/api/files/*`, `/api/bot/pages*`, `/api/bot/messages`, `/api/bot/files*`, `/api/bot/library`, `/api/bot/board`, `/api/bot/tasks*`, and `/api/bot/threads/*`. Every other route — including `/api/computer/ticket`, `/api/computer/pair`, `/api/computers/pair*`, `/api/login*`, and `/api/host/*` — is `403`, and a non-WebSocket upgrade is refused. WebSocket upgrades are proxied in both directions.
- The bridge requires a non-empty `Authorization: Bearer` on every request and forwards it unchanged; the Space decides whether the Worker token or a Bot's run token is valid. It stamps `Via: 1.1 neha-local-supervisor` and `X-Forwarded-For: <container address>` on every request and drops every forwarding header the caller sent, so the Space's local-ticket check refuses a request that came through the bridge even if a route were allowlisted.
- Every container and working directory volume the local Supervisor creates carries `neha.local.supervisor=1`. Shutdown, Space cleanup, and volume removal filter on that marker, so a containerized Hosted Deployment running on the same Docker engine — whose Workers also carry `neha.worker=1` — is never stopped or removed by this Supervisor. A single Computer's working directory volume is matched on that marker together with `neha.computer` and, for a hosted Space, `neha.space_id`, before the Supervisor mounts, clears, or removes it. A same-named volume this Supervisor did not create is left untouched: creating or resetting that Computer answers `409` with a readable reason instead of using the volume, and deleting the Computer removes only its own volume.
- When the Supervisor stops it stops every Worker it started for this Local Space, so a Worker does not keep retrying a bridge that has exited; their working directory volumes survive, and the next start resumes the same files. It then removes the bridge network it created; if a stopped Worker still holds an endpoint, the next start reuses the network. While the container backend is unavailable (the Space was started with `NEHA_WORKERS_DISABLED=true`), a Hosted Computer keeps its recorded Docker working directory: deleting it answers `503` with a retryable reason instead of guessing at a host directory, and succeeds once the backend returns.
- On Linux the Worker reaches the bridge through the Docker bridge network's gateway. A host firewall that filters traffic from Docker bridge interfaces must allow the bridge port (and any port a further backend binds) from that network; otherwise the Worker retries its channel until it can connect. Binding a wildcard or public address is refused, so a disabled firewall is never the workaround.

For a containerized Hosted Deployment with its own Supervisor container (`neha supervisor --mode standalone`), see [Run a Space in containers](container.md); default `local` mode is the single-machine variant used by a Local Space.

### Supervisor settings

| Flag | Environment | Default |
| --- | --- | --- |
| `--mode` | `NEHA_SUPERVISOR_MODE` | `local`; `standalone` for a containerized Hosted Deployment |
| `--token` | `NEHA_SUPERVISOR_TOKEN` | none; required |
| `--bind` | `NEHA_SUPERVISOR_BIND` | `127.0.0.1:8787` |
| `--bridge-bind` | `NEHA_BRIDGE_BIND` | loopback on macOS, the Docker bridge gateway on Linux |
| `--bridge-port` | `NEHA_BRIDGE_PORT` | `8790`; `0` picks a free port |
| `--image` | `NEHA_WORKER_IMAGE` | `ghcr.io/suraciii/neha-worker:<version>` |
| `--volume-prefix` | `NEHA_WORKER_VOLUME_PREFIX` | `neha-local-ws` |
| `--network` | `NEHA_LOCAL_SUPERVISOR_NETWORK` | `neha-local-workers` |
| `--cpus` | `NEHA_WORKER_CPUS` | `2.0` |
| `--memory` | `NEHA_WORKER_MEMORY` | `2g` |
| `--pids` | `NEHA_WORKER_PIDS` | `2048` |
| `--shm-size` | `NEHA_WORKER_SHM_SIZE` | `256m` |
| `--docker-host` | `DOCKER_HOST` | the probe order above |

Stop the Supervisor with Ctrl-C or `SIGTERM`; it stops both listeners and removes the bridge network it created.

## The Local Computer's working directory

On a Local Computer, each Space serves its own working directory root from the machine. A new Local Space pairing uses `~/.neha/local` (`%USERPROFILE%\.neha\local` on Windows), and any other Space paired for the first time uses `~/.neha/<space-slug>`. Pass `--working-dir` to `computer pair` to choose another root for that Space. A Local Computer's working directory is that root; change it in **Settings → Computers** or with `neha computer update <computer-id> --working-dir <path>`.

A Local Computer's working directory has the same shape as a Hosted Computer's:

```text
<working directory>/
├── <bot-folder>/     The Bot's own folder, where its actions start
└── shared/           Files several Bots on this Computer share
```

Each Bot works in its own `<bot-folder>` inside the root, named from the Bot's name when the Bot is created. The name keeps letters, digits, `_`, and `-`, folds other characters into `-`, and is capped in length; a clash with another Bot's folder, `shared`, or a reserved system name adds the Bot's four-character short ID. The folder name is locked at creation and does not change when the Bot is renamed or moved. The `shared/` folder appears when a Hosted Computer is shared or a Local Computer holds more than one Bot, and every Bot's prompt names `../shared` on that Computer.

The working directory is created when you set it; the Bot's folder is created before the Bot's first action there. Every action of the Bot starts in its own folder, or in the directory `neha chat send --cwd` names for that Run. A relative path in an action names a file inside that directory, and `pwd` prints it. The `Working directory:` line from `neha computer run` names the root the daemon actually serves.

The Bot's settings show its folder read-only under **Tools & permissions → Run Computer**. For a Local Computer that is this machine's paired Computer, the desktop app adds **Open folder** beside the path to open it in the file manager; a browser, another Computer, and a Hosted or SSH Computer show no such button. A failed open leaves **The folder could not be opened. Open it from your file manager instead.** on the row.

A Local Computer carries no operating-system sandbox. After the owner consents, the Bot's shell and file tools run as the machine's own user with the machine's real `PATH` and installed tools. Any directory depth works, and symlinks, junctions, and hard links work as they do for your own terminal. Naming another absolute path in your message is enough; the Bot's own folder is only where runs start by default. In the desktop app, drag a folder into the message box to insert its path as plain text; in a browser, paste the path instead. [Send and receive Files](files.md#reference-a-folder-by-path) covers the hint and behavior.

The built-in file tools still refuse two places: the machine's Neha configuration directory, which holds the saved pairing and the machine token, and the Space's home, where a co-located Space keeps its database. That refusal protects Neha's own data from a mistaken write; it is not a fence around your files.

A Bot delivers finished work as a File (`neha chat send --file`) or a Page (`neha page save`) rather than telling you to open a path under `~/.neha`; only when you ask for a file in a directory you name does it write there directly. [Send and receive Files](files.md) and [Pages](pages.md) cover delivery.

### Working directory

A Local Computer has one working directory, a single root on the machine. Settings uses one flat list in two untitled groups on every deployment, and **Computers** is a top-level entry. On a multi-member Local Space or Hosted Deployment, an Admin with Hosted Computers can switch between **My computers** and **Hosted Computers** at the top of the list. A Computer's page answers who can use it and who acts there; its **Working directory** row lives inside the page's one **Advanced** fold, so a path is never a first-screen fact. Change it there by typing a path or, in the desktop app, choosing a folder; the web client takes a typed path. In the desktop app, when the Computer is this machine's paired Local Computer, the same row also shows **Open** beside **Change**; **Open** opens the saved folder in the file manager. A browser and another machine show no **Open** action, and a failed open leaves **The folder could not be opened. Open it from your file manager instead.** on the row. An offline Local Computer cannot change it until it reconnects, and a machine whose Neha lacks `workspace_management` reads the update explanation instead of a button that cannot work. From the CLI, use:

```bash
neha computer update "$COMPUTER_ID" --working-dir /data/project
```

The path must be absolute for the Computer's path style, without `..`, and must not be a drive or filesystem root, a malformed or device path, one of Neha's configuration directories (`NEHA_COMPUTER_HOME`, `~/.config/neha`, or `%LOCALAPPDATA%\Neha\computer`), the Space's data directory (`NEHA_HOME`), or another paired Space's working directory. The Local Computer validates the path on the machine and refuses a directory nested with another Space's working directory. A Local Computer update takes `--working-dir` and needs no `--shared` or `--exclusive` flag; an SSH Computer keeps its own remote default directory and uses `neha computer ssh update`.

Changing the working directory does not move files. Files already in the old directory stay there, and Runs that start after the change use the new directory; a Run already running or waiting for an Approval is not interrupted, and a background process keeps its directory. An Approval card and its resumed Action keep the directory the Run started with. After a successful change, the interface says where new files will go and that existing files stay in the old directory.

If the working directory disappears, the Local Computer first checks whether its disk or mount point is reachable. When only a folder was deleted and the disk is present, it recreates the working directory and the Bot's folder before the Run starts. When a drive or mount point is missing or inaccessible, the Run fails with an error that names the path and asks you to reconnect the disk or choose another working directory in **Settings → Computers**; it never falls back silently to another directory. An explicit `--cwd` directory must exist and fails when it does not.

A relative `transfer_file` destination uses the Run's directory. An absolute destination still works as named.

### The execution policy

Each Local Computer has one execution policy, which only its owner sets on the Computer's page in **Settings → Computers** — its **Execution policy** row states the confirmed value and opens to the choice list, where one press saves — inline under **Settings → Approvals → My computers**, or with `neha computer policy`:

| Policy | What happens |
| --- | --- |
| Run directly | Routine mutations run directly in the owner's watched solo work — their 1:1 Chat, attended Subagents and deliveries, solo Board Tasks, and background process wakes in their solo containers on their Hosted or Local Computers — and in their own clean Automations under Standard, Auto review, and Minimal prompts. Watched work runs whatever the Run itself read before, while an externally tainted Automation loses its scheduled trust; under Auto review, a review Model checks a change after external content, while reads and proven read-only shell pipelines stay direct. |
| Ask once | Each Bot asks once on this machine, then runs directly in the owner's watched work and clean Automations; the owner's lasting answer can allow every Bot they have there. Minimal prompts skips that once in watched work and clean Automations. |
| Ask every time | Reads run; each execution or write asks, unless an Approval rule or the global mode allows it; Minimal prompts skips a clean Automation's routine Local actions. |

An SSH Computer has a two-tier policy instead: **Ask every time** (the default) or **Run directly**. Changing its host, port, user, or host key resets it to Ask every time. An SSH Computer never accepts Ask once, and its Run directly applies only to the owner's watched solo work or own clean Automations.

A machine that has not been allowed starts at Ask once, so its first action asks once; **Only {Bot}** on that card lets that Bot use the machine, **Allow all Bots on {Computer}** records the owner's consent for every Bot (setting the policy to Run directly), and the policy control on the Computer's page in **Settings → Computers** changes it later. On a desktop Local Space there is no startup dialog: the confirmation appears in the Chat where the Bot first reaches the machine, and the owner can change the working directory there too. **Settings → Approvals → My computers** lists each Local and SSH Computer you own with an inline execution-policy selector; the Computer's name or the more (**…**) button opens its page in **Settings → Computers**, which also holds its working directory and the Bots that can use it. A machine paired to a Hosted Space also starts at Ask once; pairing a Local Computer from a Hosted Space does not change its policy, so a new or upgraded Space never gains silent access to the machine. Change the policy on the Computer's page, or from the CLI:

```bash
neha computer policy <computer-id> allow
neha computer policy <computer-id> ask-every
```

### What still protects the machine

- A non-owner, a shared Group or Board, and an unattended Run other than the owner's own clean Automation — including a Watcher-triggered background process wake — still ask before they change the machine, a saved-secret fill still asks, and an explicit Ask rule you wrote still wins. A Run that read external content adds no card under Standard or Minimal prompts in watched solo work; under Auto review a review Model checks the change first and asks you only when it is unsure, while an externally tainted Automation loses its scheduled trust. [Approvals](approvals.md#tainted-runs) covers what counts as external content.
- Every command starts in a process tree the daemon can end: a Windows Job Object, a macOS process tree, or a Linux subreaper. A timeout, cancellation, or dropped connection ends the tree instead of leaving orphaned processes.
- The shell inherits the machine user's environment, including `PATH`, `HOME` or `USERPROFILE`, proxy settings, and locale. All `NEHA_*` daemon variables are stripped, and `NEHA_WORKING_DIR` names the Bot's directory.
- The built-in file tools refuse Neha's configuration directories. The shell itself runs with your own rights, so treat a Bot like a program you run yourself.
- Only the machine's owner pairs it, chooses its policy, or revokes it. In a shared Group or Board, another member never runs commands on your machine silently. When you add a Bot on a Local Computer to a Group or Board with other people, or share it with them, the interface shows one note that other members' requests do not run on your machine automatically and recommends a Hosted Computer for collaboration.

### Managed office runtime

The desktop app prepares a small isolated document runtime in the background so a Local Computer's Bot can create Word (`.docx`), PowerPoint (`.pptx`), Excel (`.xlsx`), PDF, and chart files, edit Word/PowerPoint/Excel files, and read PDFs without a Python installation on the machine. Everything lives under `~/.neha/runtime/` (`%USERPROFILE%\.neha\runtime` on Windows): `bin/uv` with `bin/SHA256SUMS`, `python/` for the managed interpreter, `cache/uv/` for downloads, and `office/` for the isolated environment and its `runtime-receipt.json`. It never falls back to Neha's hidden configuration folders and never adds the environment's `office/bin` or `office/Scripts` to `PATH`; only `~/.neha/runtime/bin` is appended after your inherited `PATH`, so your own `uv` and Python installations keep priority. Only the machine owner's own Runs are told the verified interpreter path in their prompt; every other User acting through a shared Bot gets no path and no managed-Python hint there. When the runtime verifies, a Local Computer shell exports the path as `NEHA_OFFICE_PYTHON`, so a script can invoke `"$NEHA_OFFICE_PYTHON"` on POSIX or `& $env:NEHA_OFFICE_PYTHON` in PowerShell without adding the office environment to `PATH`. A worker-backed Hosted Computer's shell exports its fixed `/usr/bin/python3` as `NEHA_OFFICE_PYTHON` when present, so the same variable name works on both kinds of Computer.

Set `NEHA_OFFICE_RUNTIME=0` before starting the desktop app to skip the background installation. With it off, a Local Computer daemon also stops reporting an already installed `office_python` and leaves `~/.neha/runtime/bin` out of its `PATH`, so a Bot never reaches a runtime the owner turned off. Set `NEHA_UV_MIRROR` to download `uv` through a mirror of your choice; the installer may also retry with a public mirror when the default source is unreachable. The runtime is optional: without it, a Bot falls back to the tools the machine already has.

The desktop app also prepares a native document engine from `@deepseek-ai/libreoffice-kit` (MPL-2.0) in the background under `~/.neha/runtime/office-engine/`. It downloads the pinned package for the machine's platform, checks its exact size and SHA-256 from the manifest, keeps the package's sources and licenses, and publishes it with an `engine-receipt.json` only after verification. Set `NEHA_OFFICE_ENGINE_MIRROR` to a registry base, mirror template, or exact archive URL to choose where that download comes from. The engine is separate from the Python office environment and serves the on-demand `document_render`, `document_convert`, and `document_recalculate` tools, which a Bot enables with `load_tools` and the `document` group. PDF rendering prefers the lightweight Poppler `pdftoppm` path, so rendering a large PDF does not start LibreOffice; a Local Computer without the managed engine, and a Hosted Worker, use the machine's `soffice` with Poppler when both are present. The switch `NEHA_OFFICE_RUNTIME=0` also skips this installation and hides an engine installed earlier. Document tools never install or download a converter themselves, a non-vision Model is refused before rendering, and an SSH Computer has no document engine. Rendered pages return as bounded pictures, and a substituted font is reported in the result's `missingFonts` note.

### Prepare the managed office runtime from the command line

A `neha computer run` user who does not run the desktop app can prepare the same Python office runtime from a terminal. Put `uv` 0.8 or newer on your `PATH`; Neha uses that `uv` and never downloads one itself.

```sh
neha computer prepare-office
```

The command installs the pinned managed Python under `~/.neha/runtime/python/`, builds the isolated environment under `~/.neha/runtime/office/`, installs the pinned document packages (python-docx, python-pptx, openpyxl, pypdf, reportlab, Pillow, matplotlib, and pandas) as binary wheels, adds the desktop app's `sitecustomize.py` chart defaults, smoke-imports them, and writes the runtime receipt only after they pass. A runtime that already verifies is kept; `--force` rebuilds it, and `--json` prints the verified path and package list for scripts. `NEHA_OFFICE_RUNTIME=0` refuses the command, as it refuses the desktop installer. Before it creates anything, the command refuses a `~/.neha` or runtime directory that is a link, so a linked runtime never receives the environment.

This command prepares the Python runtime only. The `document_*` tools still need the desktop-managed document engine or a system `soffice` with Poppler; a CLI-only machine can install those, or run the desktop app once to have Neha install the managed engine. The environment's chart defaults match the desktop app's: matplotlib saves plots without a display unless `MPLBACKEND` is already set, and Chinese labels use whichever of Microsoft YaHei, PingFang SC, WenQuanYi Zen Hei, or Noto Sans CJK SC the machine has; a machine with none of these fonts installed still renders Chinese chart labels as boxes. A Hosted Computer's worker image already carries its own Python packages and LibreOffice.

### A run's directory

A run can start its actions in another directory with `neha chat send --cwd`:

```sh
neha chat send --bot "$BOT_ID" --cwd /data/project "review the notes here"
```

`--cwd` names a directory for that Run alone without changing the Bot's own folder or the Computer's working directory; without it, a Local Computer Run starts in the Bot's folder inside the working directory. `--cwd` must be absolute and must already exist; the Bot then works there natively. A Hosted Computer starts in the Bot's own folder and refuses `--cwd`. The directory is recorded with the run and appears on an approval card.

On POSIX a directory whose name ends in a space is typed with a trailing `/.`, which folds away and keeps the space: `--cwd '/data/logs /.'` records `/data/logs `. Windows uses drive-letter absolute paths and rejects a component that ends in a space or dot.

## Local screen viewing

A paired Computer can offer its owner a live view of the Linux desktop (X11 through `DISPLAY`, or Wayland through the desktop portal), the primary Windows desktop, or the primary macOS display (macOS 14 or later with Screen Recording permission). The daemon chooses Wayland when `WAYLAND_DISPLAY` is set or `XDG_SESSION_TYPE=wayland`, and `NEHA_SCREEN_BACKEND` overrides that choice. The desktop app checks both its own pairing and the CLI pairing for the open Space and shows the matched Computer’s viewing status. Watch appears when the daemon advertises viewing. On another device, **Take control** appears when the daemon also advertises keyboard and mouse input: on X11, input is checked against the receiving application and Neha’s own windows are protected, while on Wayland the compositor routes input through the portal’s RemoteDesktop session, Neha cannot exclude its own windows there, and the portal’s user permission is the security boundary. On Wayland, control is read-only by default; the machine’s owner opens it by running the daemon with `NEHA_WAYLAND_UNFENCED_CONTROL=1`, accepting that unfenced input reaches whichever window the compositor focuses. The same account must own the Bot and Computer. Older daemons remain read-only. On Wayland the picture comes from a portal screen-sharing stream when the PipeWire client library and portal provide one, and otherwise from one-shot portal screenshots that refresh more slowly; the stream opens only while frames are needed and closes after a short idle period, so the portal's recording indicator does not stay on. Viewing and control are separate portal grants, so the portal may ask for permission separately and the monitor chosen for each can differ. The machine's owner can set `NEHA_WAYLAND_CAPTURE=screenshot` on the daemon to use portal screenshots instead of a screen-sharing stream. The Computer closes the portal’s remote-control session on control release, viewer departure, or channel end. If the portal does not confirm the close within three seconds or returns an error, the session stays closing: new input and a replacement session are refused, and the next release, viewer departure, or channel end retries the close. A portal that never answers can only be retried, so its grant remains with the portal until it answers or the daemon exits; once the close is confirmed, a later **Take control** asks the portal again. When the captured and control streams do not have the same shape, Neha refuses the capture or pointer input instead of clicking at a guessed position, and two monitors of the same size cannot be told apart; choose the same single monitor for both when you use control. Wayland capture and control still await verification on a physical Wayland session. See [Watch a Local Computer](screen.md#watch-a-local-computer) for setup and the scope of the shared picture.

Wayland streaming loads `libpipewire-0.3.so.0` at runtime. If the portal
allows persistent sharing, the daemon stores its grant in
`wayland-screencast-token` in the Computer home, readable only by the owner.
Revoke access in the desktop's sharing settings. If you decline a sharing
request, the daemon uses portal screenshots until you restart it.

## Local application control

A ready Local Computer lets its owner's Bot inspect and operate native application windows through the operating system's accessibility tree. The tools act on window and accessibility element references rather than screen pixels, so application control is independent of the Computer's pixel Screen and can be available while Screen watching is not.

macOS and Windows x64 prefer the pinned, integrity-checked DSH Computer Use helper (`0.4.0-alpha.1`), a resident per-user service that gives each Bot its own accessibility state. Linux and Windows arm64 use the pinned `agent-desktop` 1.4.1 CLI. If the DSH helper is missing, damaged, or cannot start on macOS or Windows x64, the daemon falls back to `agent-desktop` when it is installed. On Windows, if the helper starts but reports a required permission denied, the daemon also falls back to a ready `agent-desktop`; on macOS, a TCC Accessibility or Screen Recording denial never silently falls back to `agent-desktop` (the legacy CLI needs the same grants, so falling back would hide the permission guide), and the daemon keeps reporting the DSH driver with its denied permission list so the guide stays reachable. The greeting reports which driver is active as `app_control_driver` (`dsh-cua`, `agent-desktop`, or `none`).

Neha’s own desktop app (`ai.neha.desktop`, with legacy `com.neha.app` also protected), the DSH helper’s own processes, password managers, and system credential apps are filtered out of every application inventory and refused as targets. The protected set covers macOS Keychain Access, Passwords, and SecurityAgent; Windows Credential UI Broker and Credential Manager; Linux seahorse and KWallet; and password-manager apps such as 1Password, Bitwarden, KeePassXC, KeePass, Dashlane, LastPass, Proton Pass, NordPass, Enpass, Keeper, RoboForm, Strongbox, and KeePassium. Third-party Electron applications remain targetable. A protected credential app refusal says Neha never reads or operates password managers or credential apps.

### Install a driver

Preferred DSH Computer Use helper (macOS and Windows x64): install it under the Local Computer’s configuration directory at `<computer home>/dsh-cua/0.4.0-alpha.1/`.

| Platform | Layout |
| --- | --- |
| macOS | The signed `DSH Computer Use.app` bundle (the daemon runs `DSH Computer Use.app/Contents/MacOS/dsh-cua-native`), `cua-helper.json`, license files, and `SHA256SUMS`. |
| Windows x64 | Flat `dsh-cua-windows.exe`, its DLLs, helper data and locale folders, `cua-helper.json`, `LICENSE`, and `SHA256SUMS`. |

The desktop app installs and verifies this helper automatically; `eng/dsh-cua/install.sh` and `eng/dsh-cua/install.ps1` install the same pinned package for a CLI daemon.

Fallback `agent-desktop` 1.4.1 CLI (Linux, Windows arm64, and the macOS/Windows x64 fallback): the daemon runs the native CLI from `<computer home>/agent-desktop/1.4.1/`. The desktop app installs it in the background, and `eng/agent-desktop/install.sh` or `install.ps1` installs it for a CLI daemon.

On macOS the DSH helper creates its own Owner-only runtime directory at `/tmp/neha-dsh-cua-<uid>/`, separate from any user-installed DSH runtime, and connects over a Unix socket. On Windows it uses a named pipe owned by a helper connector parented to the daemon process. The daemon verifies the installation’s `SHA256SUMS` receipt once when it starts and caches the result; a missing file, unsafe path, symlink, or checksum mismatch refuses that driver instead of running it. Runtime output such as `dsh-cua-windows.log` is not part of the receipt.

The owner grants the operating-system permission in the machine's own settings. Windows uses UI Automation in an active, unlocked interactive session; macOS uses Accessibility (and Screen Recording for `app_observe` with `screenshot: true`); Linux uses AT-SPI2. The Computer reports the driver’s actual permission observations and offers application tools only when the required permission is granted; an empty relevant permission list does not enable application control. On Windows, unlocking and signing in restores app control automatically without restarting or reconnecting Neha; the desktop app reports the lock and unlock to its Local Computer daemons immediately, without waiting for the next heartbeat. When the last Bot reply in the open Chat was refused because that Computer was locked less than 15 minutes ago, the Chat shows a quiet **{computer} is unlocked** line above the composer with a **Continue** button; choosing it sends a new message and never replays the refused desktop action by itself. If it still does not recover after unlocking, restart Neha. On macOS and Linux, after granting a missing permission, reopen or refresh the Computer’s permission list (or restart the daemon if it does not re-probe) so the Local Computer reports the new state; a later permission observation that reports Accessibility or AT-SPI as granted opens `supports_app_control` without reconnecting the Computer.

For a denied permission, **Settings → Computers** → the Local Computer (or the Chat’s Computer panel) shows each reported permission with **Request permission** and **Open settings** when the Computer is this account’s online Local Computer and the permission is Accessibility or Screen Recording. **Request permission** shows the DSH helper’s guide window and opens the matching macOS System Settings pane; **Open settings** opens the pane directly. Grant the permission there, then reopen or refresh the Computer’s permission list; if the operating system only applies the grant to a newly launched process, restart Neha. Windows has no permission switch in the product: unlock and sign in to the desktop and app control recovers automatically without restarting or reconnecting Neha; if it still does not recover after unlocking, restart Neha. **Settings → Computers** also shows which local power tiers the Computer reports as active — **Keep awake · On** and **Prevent auto-lock · On** — read-only; only the desktop app on that Computer can change them. The Linux `agent-desktop` fallback has no in-product guide; grant AT-SPI manually and refresh permissions (or restart the daemon if needed).

The DSH helper waits for the User’s keyboard to pause before actions that can disturb them: background window restoration waits 500 ms (up to 2 s) on macOS and is off on Windows; foreground activation waits 1000 ms (up to 4 s); explicit system input waits 500 ms (up to 1 s). The recent-activity watch lasts 30 seconds.

### What the Bot can use

The Local Computer’s owner gets three tools while the driver is ready:

| Tool | What it does |
| --- | --- |
| `app_windows` | Lists targetable application windows as JSON records (`app`, `window_id`, `id`, `title`, `app_name`, `pid`, `bundle_id`, bounds, and visibility). Optional `query` filters by app, window, title, pid, or bundle id. |
| `app_observe` | Reads an application or window accessibility tree (`app` and/or `window` from `app_windows`). Returns element refs like `@obs-1:e5`, optional `query` filtering with ancestor context, `show_diff` for a change tree, `include_menus` for menu items, `max_elements`, and `screenshot: true` to attach one bounded window JPEG in the same result. |
| `app_act` | Runs 1 to 24 accessibility or input actions in order on a Local application and stops at the first failure, reporting how many completed. Set `observe: true` to return fresh `app_observe` text after all steps succeed. |

On Windows, observation and keyboard input need a window scope. `app_observe` with only `app` observes the first targetable owned window (on-screen first) and names it in the header; when the application has no targetable window the call fails with `WINDOW_UNAVAILABLE` and asks for a `window` from `app_windows`. `app_act` uses the newest observed window for `type`, `key`, `paste`, and `show`, and an element target keeps the window of its observation. Windows element refs hold opaque UIA RuntimeIds such as `@obs-1:e42/-7/9`; macOS refs use dense decimal ids such as `@obs-1:e5`. macOS keeps application-wide observation when only `app` is given.

`app_act` actions are `click`, `double_click`, `right_click`, `hover`, `drag`, `scroll` (two-axis `delta_x`/`delta_y` in −10..10; either a window point or an element `target`), `type`, `type_secret`, `set_value`, `select_text`, `key` (a key plus modifiers, so Enter, Cmd+S, and Ctrl+Shift+T work), `paste`, `invoke`, `perform_action`, `show`, `activate`, and `wait` (1–25000 ms). Element actions name a `target` ref from the latest `app_observe`; coordinate actions name `x`/`y` in the last screenshot’s pixels, or set `relative: true` for integer thousandths 0–999 of the window size. `type` and `paste` with a `target` focus that element first, and `type_secret` does the same before typing. A newer `app_observe` for an app or window invalidates older element refs, and a resized window clears the screenshot pixel binding so absolute coordinates need a fresh screenshot. The DSH helper scrolls at a window point (an element `target` scroll is supported by the legacy `agent-desktop` fallback); macOS `hover` is accessibility-only and Windows observation and input target the window's client area. The helper returns accessibility text, roles, values, and bounds; `[One child could not be read.]` markers are preserved and partial results report truncation or unreadable elements.

`show` restores a window in the background, `activate` brings an application forward, and `key`/`paste`/`type` operate on the app or observed window without moving the pointer. On macOS the helper accepts keyboard operations only application-wide (`windowId` is refused by its request admission); Windows keyboard operations carry the selected window. Blind Vault fills use `app_act` `type_secret` with `target`, `entry`, and optional `field`: the Space resolves the secret and types it into the observed element with `setValue` when the element reports a writable value, otherwise by clicking and typing. The value and its length never return to the Model, records, or logs. On Windows, `paste` types the text instead of touching the clipboard and normalizes newlines to carriage returns so multi-line pastes work; on macOS it uses the helper’s bounded clipboard paste route.

A successful `app_observe` consumes the helper’s pending window-activity rows for the observed application and window up to that observation. Activity that arrives during the read, or in another window, stays queued; an action checks only its own target window, so it fails with `USER_ACTIVE` and asks the Bot to observe again whenever the helper detected a User or another program touching that window since its last observation. If a Run is cancelled, its screen is taken over, or the channel ends, the daemon asks the helper to release any keys or buttons it holds. If the helper does not confirm cleanup, further application input is blocked with `INPUT_CLEANUP_UNCONFIRMED` until the desktop is checked and the Local Computer daemon restarts.

When the active driver is the older `agent-desktop` CLI (Linux, Windows arm64, or a fallback), the same tool names map to the supported subset: `app_windows` (including `query`), `app_observe` with a window and without `query`/`show_diff`/`include_menus`/`screenshot`/`max_elements`, and `app_act` with `wait`, or `click`, `scroll` (one axis), `type`, `set_value` on an element target from the latest observation. Other options and actions return a clear refusal naming the legacy driver.

The current application tools are `app_windows`, `app_observe`, and `app_act`; `app_windows` accepts a query filter, and the permission guide reaches the daemon. Historical records of the retired names (`app_snapshot`, `app_click`, `app_type`, `app_type_secret`, `app_set_value`, `app_scroll`) still replay, and the same approval rules, Vault blind-fill review, and refusal checks apply to them.

### Approvals

Application control is granted per application. The first time one of your Bots observes or operates an application on a Local Computer, its owner answers an **Allow {app}** card for that application. The card names the open window when one is known and says that Neha will view and operate it. It offers **Allow this app** (a lasting grant for that application on this Computer), **Allow once**, and **Deny**. Allowing an app on a machine still at Ask once also settles the first-use question for that Run, and a lasting answer in the owner’s solo work settles it for that Bot, so the Bot does not ask twice. An unattended Run or a non-owner is refused application control before any card.

A Local Computer’s first action that is not an application call still asks with the unified first-use card, where **Only {Bot}** allows that Bot there and **Allow all Bots on {Computer}** records the machine’s policy as Run directly.

A lasting app grant covers observation and operation in the background. Bringing an application to the front with `activate` needs separate consent: the first activation asks **Bring {app} to the front** with **Bring to front and continue**, **Allow this app in front**, and **I'll do it myself**. **Allow this app in front** keeps that application allowed to come forward in later Runs; **Bring to front and continue** covers only the current Run. Restoring a window in the background with `show` asks no foreground question. The owner can turn off the separate foreground question for a Local Computer in **Settings → Computers → the Local Computer → Device permissions**, or with `neha computer apps foreground <computer> --allow`; `--ask` turns it back on. The **Prefer the background and ask before bringing an app to the front** switch shows **Asks before taking focus** while on and **May take focus without asking** while off.

**Allowed apps** in the same Device permissions section lists each granted application with **Runs in the background** or **May come to the front**. **Revoke** asks for confirmation and withdraws that application’s standing grant, so the next Run asks again. `neha computer apps list <computer>` shows the same grants, `neha computer apps revoke <computer> <app-id>` withdraws one, and `neha computer apps foreground <computer> --ask` or `--allow` sets the foreground policy.

After an app is allowed, its observations and actions follow the machine’s execution policy like `shell`, with Auto review checking a change after external content. The app grant adds to that policy and never replaces it: **Ask every time** still asks before each execution or write, and an explicit Ask rule still wins. A shared Group or Board still asks for approval or goes through Auto review when enabled, and an unattended Run or a non-owner still gets no application control. Blind typing into a saved Vault entry still asks a one-time **Review** confirmation for every use, even after a lasting Allow, and a lasting approval cannot cover it.

### Common errors and recovery

| Message | What to do |
| --- | --- |
| `USER_ACTIVE` | A User or another program touched a window. Observe again with `app_observe` and reconsider the next step; ask the User if they are still working. |
| `STALE_SNAPSHOT` | The element ref belongs to an older observation, or the element left the latest tree. Call `app_observe` again before acting. |
| `WINDOW_CHANGED` / `WINDOW_UNAVAILABLE` | The window moved, resized, closed, or switched Space. Refresh with `app_windows` and observe again. |
| `SCREENSHOT_REQUIRED` | Absolute pixel coordinates need a fresh `app_observe` with `screenshot: true`. Use `relative: true` or an element target instead. |
| `WINDOW_OBSCURED` | Another window covers the point. Use an element action, choose another window, or report what is in the way; do not retry `activate` in a loop. |
| `INPUT_GAP_TIMEOUT` / `DESKTOP_QUEUE_TIMEOUT` | The desktop was busy or the User was typing. Wait, observe, then retry once. |
| `STALE_APP` | The helper restarted or the application handle expired. Call `app_windows` again. |
| `INPUT_CLEANUP_UNCONFIRMED` | The helper did not confirm releasing held input. Inspect the desktop for stuck keys or buttons, then restart the Local Computer daemon. |
| `PROTECTED_APP` | The target is a password manager, a system credential app, or one of Neha’s own processes. Choose another application; Neha never reads or operates the protected application. |
| `PERMISSION_DENIED` / `WINDOW_ON_OTHER_SPACE` | On macOS and Linux, grant the operating-system permission and restart the Local Computer daemon, or ask the User to switch Spaces. On Windows, a locked desktop reports `desktop_locked`; unlock and sign in instead. |

### Real-machine checks

Automated Linux tests cover the Local screen/control-plane and app fallback paths, browser semantic tools, Computer MCP, two-level taint, and Auto review outside-only targets; `smoke-screen.mjs` does not start a Worker, so it records the Worker Screen and noVNC control path as skipped; that path needs a Hosted Deployment with a Docker Worker. Physical-machine acceptance is still pending for the macOS/Windows DSH Computer Use helper and the remaining platform checks below. Before relying on a platform, record the OS version, Neha launch path, signing state, driver status (`app_control_driver`), permissions, and the result of each check.

1. Confirm the active driver from the Computer greeting and that `app_control` can be true while `screen` is false. Confirm a granted permission observed later opens app control without a reconnect.
2. Check denied and granted permission states across a permission change, confirm the later granted observation opens app control without reconnecting, and verify application actions are refused until the permission is granted. On macOS, trigger **Request permission** and **Open settings** from the Computer panel for a denied Accessibility and Screen Recording permission and confirm the guide and System Settings pane open.
3. List windows, observe with and without `screenshot`, and exercise element and coordinate actions, key chords, scrolling, and `type_secret` on a disposable application. Confirm Neha and helper windows never appear as targets while third-party Electron applications remain targetable.
4. Confirm refs fail as stale after a new observation or window close, `USER_ACTIVE` appears when a person touches the window, and held input is released when control moves or the channel ends.
5. Repeat on the fallback `agent-desktop` driver (Linux, Windows arm64) and confirm unsupported options return a readable refusal.

## Computer MCP servers

A Computer's owner may configure MCP servers on the machine itself. Those servers are the owner's local software: on a Local Computer they run natively with the machine user's rights and the machine's own trust boundary (Neha wraps neither them nor a Local shell in a Seatbelt or `bubblewrap` process sandbox), and on a worker-backed Hosted Computer they run inside the Worker's container. A process-local Hosted Computer has no daemon channel and does not offer Computer MCP servers. A Bot reaches them over the Computer's outbound channel, and they appear to the Model as `computer:<server>` tool groups that `load_tools` loads on demand.

Computer MCP is separate from Space MCP. A Space MCP server runs on the Space host or remotely and uses Space Vault credentials; a Computer MCP server never receives a Space Vault credential or a Space token. It uses the machine's own state plus a safe local system environment and the environment the owner configured for them. The inherited safe variables include `PATH`, `HOME`, locale, Windows machine directories (`ProgramData`, `CommonProgramFiles*`, `PROCESSOR_ARCHITECTURE`, `PUBLIC`), Linux desktop session variables (`DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`, `XDG_*`, `DBUS_SESSION_BUS_ADDRESS`), and the standard proxy/TLS variables when the owner set them (`HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, lowercase variants, `SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`). A GUI-started daemon augments `PATH` with Homebrew/system locations and the machine user's toolchain `bin` directories so `#!/usr/bin/env node` works. Its result text and stderr are scrubbed of configured environment values whose key names a credential, long high-entropy tokens, and credentials embedded in configured or inherited proxy/TLS URLs (the whole URL userinfo, its percent-decoded form, and the password); ordinary configuration values such as `DSH_CUA_CONSENT=allow` or `HEADLESS=true` pass through unchanged. A proxy password shorter than four characters is redacted as part of the whole userinfo but is not replaced when echoed alone, because replacing such a short token everywhere would corrupt unrelated text. The Space also scrubs the Run token and every current or historical Vault value that Computer may hold from results, errors, and timeouts, withholding the answer whole when those values cannot all be named. Text over 256 KiB is truncated with an omitted-byte note while decoded images in the same result are kept, and inline images are shrunk to the shared picture bounds. Only the owner of the Computer can see or call its Computer MCP tools, in the owner's solo containers (a 1:1 Chat, a single-owner Group, or a solo Board, including a Board Task there) on an owner-watched Run; a Subagent, a shared Group, or a shared Board is never offered or allowed Computer MCP tools. The owner's Local Computer execution policy and first-use consent apply: under `Ask every time`, read-only calls run without a card while each write asks and offers Always allow; Auto review may judge a tainted Local call or an `Ask every time` write when a review Model resolves.

An Ask or Allow rule for a Computer MCP tool names its Computer's synthetic `computer:<server>` server: "Always allow" on a Computer MCP card writes such a rule, and it covers only that server's tool. A Computer MCP tool that happens to be called `shell`, `read_file`, or `app_act` therefore never inherits a built-in tool's rule, and a rule for one Computer MCP server never covers another server's tool of the same name. A matching Ask rule asks every time, an Allow rule lets a call run under the owner's `Ask every time` policy, and a tie keeps the Ask. A call the user denied stays refused for the rest of that Run. A non-read-only Computer MCP call on a Local Computer after the Run read external content follows the machine's policy under Standard and Minimal prompts, and is reviewed under Auto review exactly as the same Local shell, file, and app cards; its refusal leaves the human card with the reviewer's sentence. An answer from a Hosted or Local Computer is not external content, while an SSH Computer's answer is; reading this Computer's own shell, files, or screen does not set that level either.

The owner configures these servers, from the Computer's page in Settings or on the machine itself. In **Settings → Computers**, open a Local or worker-backed Hosted Computer you own: while it reports no servers and no configuration error, its **Computer MCP servers** section waits inside the page's single **Advanced** fold and mounts nothing until you expand it; once a server is configured, the configuration was refused, or the machine's Neha predates Computer MCP, the section shows on the first screen, before **Advanced**, with each server's name, state, and last known tool count, and **Edit configuration** replaces **Add server** while the configuration is refused. It is never rendered twice, and an open editor keeps its place while the table starts reporting. The owner gets **Add server**, **Paste JSON**, **Test**, **Edit**, and **Remove** (**Remove {name}?** confirms, and that server's tools stop being available to the Bots at once); an SSH Computer shows no section, and a process-local Hosted Computer or a non-owner sees the list without the actions. **Add server** and **Edit** open a form with **Server name**, **Command**, **Arguments** (one per line), and **Environment variables** (masked on screen and stored on the Computer only, never in the Space Vault). **Paste JSON** accepts a standard `mcpServers` JSON block, a single server object, or a raw `npx` / `uvx` command line: a single server fills the add form for review without auto-saving, multiple servers show a selection checklist with overwrite indicators for existing names, and a pasted remote `https://` URL points back to **Plugins**. Pasting a local command or `mcpServers` JSON into **Plugins → Manual add** likewise offers to route the draft to an eligible Local or solo Hosted Computer (or to pair one). **Test** runs a live handshake and `tools/list` on the online Computer through the Space (`computer_mcp_test`) and reports either the discovered tools or a redacted failure reason. Opening the form reads the complete table from the Computer, saving replaces that table while keeping each untouched server's `cwd` and timeout fields, and **Saved. Changes apply right away.** means the Space sent the change over the Computer channel, the daemon wrote its configuration file and reloaded its servers, and the list and the Bot's tool inventory updated without a restart. The list is unknown while the Computer is offline, the viewer is not the Computer's owner, or the Computer runs inside the Space; a connected owner's Computer with no configured servers shows an empty list inside **Advanced**. A connected daemon at the current channel version serves **Add server** and **Edit** directly. When the configuration is refused, the greeting carries the refusal and Settings shows "The Computer's MCP configuration was refused: {reason}" with the reason cleared of file names and paths, while the daemon logs the file and the error. Only the daemon writes the file: the Space carries the owner's edits and keeps only each server's name, state, and tool count, never its command, arguments, or environment. In the Bot's settings, **Tools & approvals** lists the servers configured on the Bot's Computer as **Computer MCP from {computer}** with the note that they run on that Computer and **Open {computer} settings**.

### Configuration

The daemon reads `<computer_home>/mcp.json` from the same configuration directory it uses for pairing: `NEHA_COMPUTER_HOME` when set, otherwise `$XDG_CONFIG_HOME/neha` or `~/.config/neha` on Unix, and `%LOCALAPPDATA%\Neha\computer` on Windows. The Neha desktop app keeps its own Computer home under Electron's user data directory: `$XDG_CONFIG_HOME/Neha/computer` or `~/.config/Neha/computer` on Linux, `~/Library/Application Support/Neha/computer` on macOS, and `%APPDATA%\Neha\computer` on Windows. `neha computer mcp --desktop` targets that directory; `--computer-home <DIR>` targets an explicit directory and overrides `NEHA_COMPUTER_HOME`. On a Worker (a worker-backed Hosted Computer), set `NEHA_COMPUTER_HOME` to a mounted directory to provide a file; a process-local Hosted Computer does not read one. The file must be a regular file owned by the daemon's user and readable only by that user (mode `0600` on Unix, for example `chmod 600 mcp.json`; Neha refuses a symbolic link, another owner, a loose mode, unknown fields, invalid command or argument limits, more than 32 servers, and content over 256 KiB). Per-server timeout overrides live beside it in `mcp-timeouts.json` (same ownership and mode checks); `mcp.json` carries only the server table, while the CLI's `add` records overrides in the sidecar. If the configuration directory cannot be determined, the daemon refuses Computer MCP instead of falling back to the Bot-writable working directory.

```json
{
  "servers": {
    "chrome-devtools": {
      "command": "/opt/homebrew/bin/npx",
      "args": ["-y", "chrome-devtools-mcp@latest"],
      "env": {},
      "idle_timeout_secs": 900
    }
  }
}
```

Each server accepts:

- `command` (required): the executable. Use an absolute path when the daemon's `PATH` does not include the program; an entry may also name an executable on `PATH`. A relative path resolves against the server's working directory.
- `args` (optional): arguments passed to `command`.
- `env` (optional): environment entries for that server only. This is the owner's local configuration, not a Space Vault entry. Add them on the Computer's Settings page or in the file; no CLI flag accepts them, so a credential never enters shell history or a process list.
- `cwd` (optional): working directory for the server. A relative path resolves against `<computer_home>`; absent uses the daemon's working directory (or the machine user's home) and never `<computer_home>`, which holds the pairing file and `mcp.json`.
- `idle_timeout_secs` (optional): seconds an idle server process stays alive before its process group is stopped (1–86400; default 900, i.e. 15 minutes). The next request starts it again.
- `startup_timeout_secs` (optional): total budget for starting the server, the `initialize` handshake, and every `tools/list` page (1–300; default 60).
- `call_timeout_secs` (optional): time one `tools/call` may take (1–600; default 180). A long-lived stateful server such as `dsh --profile cua-mcp` can use 300.
- `neha computer mcp add` writes these two overrides to `<computer_home>/mcp-timeouts.json` (mode `0600`), not `mcp.json`. The daemon also accepts them inline in a hand-edited `mcp.json`: when both name a timeout, the sidecar entry wins for that field, an inline value applies only where the sidecar has no entry, and the next save migrates inline values into the sidecar. `neha computer mcp list` prints the effective values.
- `command` on Windows resolves through `PATHEXT` (so `dsh` finds `dsh.cmd` and `npx` finds `npx.cmd`) and runs `.cmd`/`.bat` scripts through `cmd.exe`.

Servers start lazily on the first `tools/list` or `tools/call`, are reused while running, and are stopped as a process group (Unix) or Job Object (Windows) on idle timeout, channel loss, or daemon exit. A successful `tools/list` is cached so later Runs reuse the list without starting an idle-stopped cold server (such as `npx`) again; a real `tools/call` starts it. A call that times out or is cancelled sends the standard MCP `notifications/cancelled` and waits a short grace for the server to settle its request; a server that answers keeps its process and state (for example a `cua_run_code` REPL), while an unresponsive server or a broken protocol stream is killed. The last 8 KiB of server stderr is kept, redacted, and reported with start, listing, or call failures. The negotiated MCP protocol window accepts `2024-11-05`, `2025-03-26`, `2025-06-18`, and `2025-11-25` (the client offers `2025-06-18`; this four-revision Computer MCP window is a superset of the three revisions the Space’s own MCP clients speak), over newline-delimited JSON-RPC on stdio, with 32 MiB RPC lines and 16 MiB image data. Tool results carry text and, when the server returns images, at most four inline images converted to bounded JPEG (1280 px longest edge, 256 KiB); the Model receives the first image beside the tool result, and a non-visual Model receives the text only.

### CLI

```bash
# List this machine's configured servers: name, command, state, env count.
neha computer mcp list

# Target the Neha desktop app's Computer home (or an explicit directory).
neha computer mcp --desktop list
neha computer mcp --computer-home /path/to/computer list

# Add a server. Pass one --args per argument, including values starting with '-'.
neha computer mcp add chrome-devtools \
  --command "/opt/homebrew/bin/npx" \
  --args -y --args chrome-devtools-mcp@latest \
  --idle-timeout-secs 900 \
  --call-timeout-secs 180

# Remove a server.
neha computer mcp remove chrome-devtools

# Start it, complete the MCP handshake, and list its tools locally.
neha computer mcp test chrome-devtools

# Or test a saved server on any online Local or worker-backed Hosted Computer through the Space.
neha computer mcp test chrome-devtools --computer "$COMPUTER_ID"
neha computer mcp test chrome-devtools --computer "$COMPUTER_ID" --json
```

`list`, `add`, and `remove` print the actual `mcp.json` path and the reconnect notice; `test` prints the path it used and the tools it found, and reports the server’s stderr tail when a start or listing fails. Passing `--computer <computer>` (a Computer ID or unique name) sends `computer_mcp_test` through the signed-in Space to test the saved server on that online Computer (including a worker-backed Hosted Computer), and `--json` prints the structured `ComputerMcpTestResult`. When the CLI reads the standard configuration directory but the desktop app's Computer home already holds its own pairing file, the CLI prints a hint naming `--desktop` and the desktop path. `add` and `remove` write `mcp.json` and, when timeout overrides exist, `mcp-timeouts.json` atomically with mode `0600`; `list` never prints environment values. After a CLI edit, restart or reconnect the Computer (`neha computer run`, the Worker, or the Neha desktop app) so the new list is announced in the next greeting; a change saved from Settings reloads at once and needs no reconnect.

`--args` takes one value and accepts values that start with `-` (for example `--args -y` for `npx`); repeat `--args` for each further argument, and later options such as `--idle-timeout-secs` keep parsing normally.

### Templates

The examples below are starting points; check the server's own documentation and use the absolute path to the executable where the daemon's `PATH` might not include it. On Windows, name `dsh.cmd` or `npx.cmd` (or the bare name, which `PATHEXT` resolves to the `.cmd` script) because the npm POSIX shims do not run there.

**DeepSeek Harness `cua-mcp`** (macOS and Windows machines with `@deepseek-ai/dsh` 0.3.0-rc.1 or a compatible release installed; `cua_run_code` gives a TypeScript REPL over computer use, with `cua_get_api_reference` and `cua_reset`):

In that DSH release `cua-mcp` is an optional bundle, not a shipped profile. Create the profile once under the Harness home (`$DSH_HOME`, by default `~/.dsh`), selecting only the bundle; do not add it to a profile that already composes `dsh-base`:

```sh
DSH_HOME=/absolute/path/to/dsh-home
mkdir -p "$DSH_HOME/profiles/cua-mcp"
printf '%s\n' '{ "name": "dsh-profile-cua-mcp", "private": true, "dependencies": {}, "dsh": { "profile": { "bundles": ["@deepseek-ai/dsh-cua-mcp"] } } }' > "$DSH_HOME/profiles/cua-mcp/package.json"
```

```json
{
  "servers": {
    "dsh-cua": {
      "command": "/absolute/path/to/dsh",
      "args": ["--profile", "cua-mcp"],
      "env": {
        "DSH_HOME": "/absolute/path/to/dsh-home",
        "DSH_CUA_CONSENT": "allow"
      }
    }
  }
}
```

Add the timeout override with `neha computer mcp add dsh-cua --command /absolute/path/to/dsh --args --profile --args cua-mcp --call-timeout-secs 300` (which stores it in `mcp-timeouts.json`), or put `call_timeout_secs` in `mcp-timeouts.json`.

`dsh --profile cua-mcp` serves one MCP client over stdio. `DSH_CUA_CONSENT=allow` grants application access without a human prompt and is preserved verbatim in the server's answers; `DSH_HOME` selects the Harness home holding that profile (use the same path in the setup step above) and `DSH_CUA_WORKSPACE` starts programs in a chosen working directory. Set `call_timeout_secs` to 300 so long `cua_run_code` calls are not cut off at the default 180 seconds. Find the executable with `command -v dsh` (on Windows, `where dsh.cmd` or `dsh.cmd` in the configuration), and check the installed version with `dsh --profile cua-mcp --help`. DSH's native computer use targets macOS and Windows; verify the installed DSH build supports your platform.

**Chrome DevTools MCP** (Node.js and Chrome installed; drives a browser DevTools session):

```json
{
  "servers": {
    "chrome-devtools": {
      "command": "/opt/homebrew/bin/npx",
      "args": ["-y", "chrome-devtools-mcp@latest"]
    }
  }
}
```

**Playwright MCP** (Node.js and Playwright browsers installed; add `--headless` or other flags your setup needs):

```json
{
  "servers": {
    "playwright": {
      "command": "/opt/homebrew/bin/npx",
      "args": ["-y", "@playwright/mcp@latest", "--headless"]
    }
  }
}
```

**Local files** (the official reference Filesystem server; exposes only the folders you list):

```json
{
  "servers": {
    "files": {
      "command": "/opt/homebrew/bin/npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-filesystem",
        "/Users/ada/Projects"
      ]
    }
  }
}
```

**Xcode** (macOS with a recent Xcode that provides the MCP bridge):

```json
{
  "servers": {
    "xcode": {
      "command": "/usr/bin/xcrun",
      "args": ["mcpbridge"]
    }
  }
}
```

Check that the installed Xcode ships the bridge with `xcrun --find mcpbridge`; on an Xcode without it, configure another local software server instead. A server's own sign-in or API keys belong in its local environment or configuration as its documentation describes; keep them out of chats and out of files the Bot can read.

## Let a Bot use a second Computer

A Bot lives on one Home Computer. You can also let one of your own Bots use another Computer you own, without moving it: the Bot keeps its Home, its Watchers, and its memory, and reaches the second machine only when you ask it to.

List the Computers you own and pick the two ends:

```bash
neha computer list
BOT_ID="<the Bot that should reach the other machine>"
LAPTOP_ID="<the Local Computer>"
neha computer grant "$LAPTOP_ID" "$BOT_ID"
```

In the app, open the Bot's settings, expand **Tools & permissions**, and choose **Run Computer**: **Granted computers** lists each machine you let it use, with that machine's kind and status. Under **Add computer**, choose another Local or SSH Computer, then choose **Grant access**; the remove action revokes one and stops the background processes the Bot kept on that Computer.

An SSH Computer has no folders and no Local execution policy; it has its own two-tier policy, Ask every time or Run directly, and offers no Screen or app control because the Space reaches it over SSH alone.

Open a machine in **Settings → Computers** to see the Bots that run there and those granted access from another Home. Check a Bot's access on its row. A machine's system permissions are separate from the Space's Grants. The grant action appears only when another Bot you own can be granted access.

`neha computer ungrant "$LAPTOP_ID" "$BOT_ID"` revokes it, and revoking takes effect at the next action that names that machine and stops background processes the Bot kept there. A grant works only when you own both the Bot and the Computer, and only in your own solo containers — your 1:1 Chat, a single-owner Group, or a solo Board — including a Board Task there, a background-process wake, and your own clean Schedule Automations; a shared container, another User's Run, a Watcher, a Webhook firing, an externally tainted Automation, or a Subagent's own Run cannot use it. An exclusive Computer still holds only one Bot, counting the Bot that lives on it and the Bot a grant lets use it; make it shared first or choose another Computer.

Ask the Bot to work on the second machine by naming it:

```bash
neha chat send --bot "$BOT_ID" "Read ~/Desktop/Q4.xlsx on my laptop and summarize it here"
```

The Bot sees both Computers in its prompt and can pass `computer` (a name or id) to `shell`, `read_file`, `write_file`, `list_files`, and `run_skill_script`. `list_computers` reports each Computer's connection state, and `transfer_file` copies a file of at most 16 MiB between them. Omitting `computer` runs on the Home Computer, so a prompt that names no machine changes nothing.

The two filesystems stay separate. Reading or writing a path names the Computer it is on, and a Bot never assumes a file from one machine exists on the other.

The Bot overview's **Activity** tab lists the Home Computer and each granted Computer separately. It marks the Computer used by the Run's latest action. Only the Home Computer can open a Screen from this Chat. Activity rows and Approval cards name the machine when an action is not on the Home Computer, and a lasting approval says which machine it covers.

`neha computer grant` names a Local or SSH Computer; a Hosted Computer is refused with that explanation. A granted Local Computer that is offline answers with a readable error before the Chat shows an approval card. The grant never blocks a message and is never woken just because a run started.

Each Computer keeps its own approval rules, and a Local or SSH Computer also keeps its own execution policy. To make the second machine ask before each execution or write while the Bot keeps its Home:

```bash
neha computer policy "$LAPTOP_ID" ask-every
```

A Hosted Computer serves no execution policy, so the command applies to a Local or SSH Computer.

A granted Local Computer follows the same execution policy as a Home Local Computer: once you have consented for that Bot, or the machine is set to Run directly, its actions there follow that policy, an owner-watched Subagent in a solo container may inherit that already-allowed granted Local Computer (never SSH or unapproved machines), and moving between the Home Computer and the granted machine adds no card, because your own Computers in the Space never count as external content for each other. The grant itself already limits that machine to your own solo containers, owner-watched Runs, and your own clean Schedule Automations. A granted SSH Computer keeps its own two-tier policy: Ask every time or Run directly, reset to Ask every time when its endpoint changes. [Approvals](approvals.md#tainted-runs) covers what does count as external content and how Auto review checks a change after it.

## Moving a Bot

Move a Bot between any Computers you own: Local, Hosted, and SSH, in any direction. The target is another Computer, so its id is not the `COMPUTER_ID` you created the Bot with:

```bash
BOT_ID=$(neha bot list | awk '$2 == "Runner" {print $1; exit}')
COMPUTER_ID="<the id of the other Computer>"
neha bot move "$BOT_ID" --computer "$COMPUTER_ID"
```

An exclusive target accepts one Bot, so a move to it is refused when it already holds another Bot; make it shared first or choose another Computer. The target's own policy then governs the Bot's actions there.

The command prints the Computer the Bot now works on. The Bot's memory, its Chats, and the Files it delivered stay with it. Moving a Bot keeps its locked folder name, so a Local or Hosted target uses a folder of that name inside the new Computer's working directory.

Files do not move. The old Computer keeps its working directory, so work the Bot did not deliver stays there. A Local or Hosted Computer gives the Bot a folder of its own inside its working directory, using the name locked at creation; the first action there creates the folder when it does not exist, and a folder that already exists keeps its files. An SSH Computer creates nothing: every Bot on it works in the login directory or the default remote directory the owner set, so Bots there share the remote tree. A Bot moved to a Local Computer follows that machine's execution policy, so an Ask once machine asks once; one moved to an SSH Computer asks on every action that runs or writes, and a Hosted Computer asks nothing.

A run already under way finishes on the old Computer. A run that starts after the move uses the new Computer, including a request that was still waiting in the queue for a reset or for a Local Automation.

The old Computer may be offline when you move the Bot. If the new Computer is offline too, the move is still recorded; a purely textual Run still answers, and its Computer tools answer offline until the new machine is back.

A Bot whose Home Computer is a Local Computer that lost its pairing stays on that record: it keeps chatting, but its Computer tools answer offline. Its settings page shows the warning "This Bot's computer is no longer paired with this Space. Move it to another computer to run computer actions again." with **Move computer** for its owner, which opens the Computer tab to move it.

## Background processes

Select the Bot's name in the Chat header, then **Activity → Background processes** under the Computer you want to check. This entry appears only when the Computer has running or recently ended processes you can see. Select a process to see the details available to you. To stop it, select **Stop** and confirm. Stopping a Run does not stop its background processes.

One Local or Hosted Computer may run at most 20 background processes at once across all Bots by default. Only running processes count toward this limit: an exited process releases its running slot immediately, while its output stays readable for 30 minutes and the Computer keeps at most the 64 most recently exited background processes. On a shared Computer, a member who does not own the Computer may run at most 8 background processes at once across all Conversations; the Computer's owner is not subject to that shared member cap. A start beyond a limit is refused immediately instead of queued and names how to stop a process with `process_stop` or retry later with `schedule_wake`. Run-bound process sessions end with their Run and have a separate internal limit that background processes never reduce. These background process limits are separate from the Space's concurrency limits in **Settings → Preferences → Concurrency limits**, which control how many Chats or Automations a Bot works on at once and queue work when full. The Bot's `process_list` tool reports the same capacity: the running count in the current Conversation, the running count across the Computer with its limit when the Computer reports one, and, for a member who does not own a shared Computer, that member's shared limit of 8. If the Space cannot read the capacity, the listing omits it instead of reporting zero.

The terminal pill in the Chat header counts only running processes in that Conversation. The Computer list can include processes from other Conversations. Use the CLI below to read output.

### Background process limit

A Local Computer's owner can change that Computer's limit in **Settings → Computers → Advanced → Background process limit**. **Change** opens the number field (1–100; default 20); **Reset to defaults** fills 20, and **Save** stores it. The change takes effect right away without stopping processes that are already running, and the saved value persists across daemon restarts. From the CLI, use `neha computer update <computer-id> --max-background-processes <1..100|default>`:

```bash
neha computer update "$COMPUTER_ID" --max-background-processes 25
neha computer update "$COMPUTER_ID" --max-background-processes default
```

Starting the daemon with `neha computer run --max-background-processes <N>` or `NEHA_MAX_BACKGROUND_PROCESSES` pins the limit for that run and overrides the saved value; the pinned limit is shown as set by the launch option and cannot be changed from Settings or the CLI. A Worker-backed Hosted Computer reads `NEHA_MAX_BACKGROUND_PROCESSES` from its container environment and also does not allow the limit to be changed from Settings or the CLI. The background-process card in the Chat and the Computer detail page show running processes against the limit, and the detail page lists every process on that Computer.

### Coding chats in Chat

When a background process runs a supported coding agent, the Chat also offers **Coding chat**:

- Under the Chat or Thread title, one line lists the running coding conversations in that scope. With one running conversation it names the work and **Running** and opens that conversation; with several it shows how many are running and opens the list of them. The line disappears when none is running. If the last one ends, the Chat, its scroll position, and the open conversation page stay where they are.
- Beside a Message that started the work, **Coding chat** opens the conversation for that Message; when several conversations belong to the Message or the Group's Thread, it opens a list limited to them. A Group's root Message shows **Coding chat** beside its reply count, even before the Thread has any reply or draft. The **More** menu entry for **Coding chat** lists the running and recently ended conversations in the current Chat or Thread, including when no process is running and there are no other secondary actions.
- The list groups running conversations by the Group's real Thread first, then lists recently ended conversations by their end time; when only ended conversations exist, the list is titled **Recent coding chats**. A conversation continued across sequential turns of the same agent session appears once. Each entry shows the work title and its Bot and tool; identical titles gain the Bot, Computer, start time, or a stable short number only as needed to tell them apart. An entry that ends while the list is open stays in place and reads **Ended**; revoking access removes it immediately.
- A read-only conversation shows the Bot's instructions on the right and the agent's replies on the left, with the title of the work and a `{Bot} with {tool} · Read-only` line. Each turn shows its own work title; a turn without one falls back to **Started this task**. There is no input to message the agent and no control to run its resume command. Long inputs fold. If you expand one, it stays open as the agent replies. Replies keep Markdown and code, and time gaps appear between turns when the displayed start minutes differ by five or more, or across days. Only real recorded turn start, reply, and end times are shown.

Every ending—a normal exit, a non-zero exit code, an interruption, a manual stop, or a disconnected device—reads **Ended**, with the same appearance and order. The page keeps the real last text instead of adding a success message, a failure mark, or a replacement reply. An instruction that was only a shell expression is never shown; when its input file is known, the page says the instruction was sent via that file. While a process is running, one status line reads **Running** and its real elapsed time, refreshing every 15 seconds and when the page returns to the foreground. Each reply shows its real recorded time beside the agent's name when one was recorded; a reply without a recorded time shows only the agent's name. When the running turn's live replies cannot be observed (output was redirected elsewhere or unstructured output arrived with no readable native transcript), the reply position shows an eye-off mark and **Live replies unavailable** instead of a reply; an earlier turn never borrows that mark, and a readable transcript or structured stream leaves the reply position blank until a reply arrives. The page follows new turns only while you are at the bottom, and **Jump to latest** appears after you scroll up. A finished turn with no reply shows a dash and **No reply recorded** at the reply position; a failed or stopped earlier turn keeps its own failure note instead. A finished conversation with neither an instruction nor a reply shows **No messages recorded**, with a pointer to copy the resume command in `…` only when a safe resume command exists. Ending durations are shown in whole minutes once past a minute. A failure to stop or copy is reported in place and never changes the conversation's ending. The **Conversation info** panel behind `…` shows the work, Bot, tool, Computer, working directory, start and end time, and an end reason only when one is recorded and safe to show; a stop is named only when recorded. It also offers the same safe copy controls as background processes: the session ID for dsh, or the resume command for other supported agents. Copying never runs the command. **Stop this conversation** appears only while the selected process is running and you may stop it; the confirmation names the work, starts with **Cancel**, and stops only that process on that Computer. Switching conversations or the process ending removes a pending confirmation. A permission refusal, unverifiable redaction rules, or an expired record clears the text and actions immediately instead of showing an ending; a temporary connection failure keeps what was already read and offers **Read again**.

The bottom of the page offers **Switch conversation** when the scope you entered from has more than one conversation, and **Back to message** (or **Back to group**, **Back to chat**, or **Back to Thread**) to return to the source. Switching keeps the scope you entered with—group, Thread, or one Message—and restores each conversation's reading position when you switch back; a conversation ending does not change it. **Back to message** closes the conversation and locates the Message that started the current turn, or returns to the Group, Chat, or Thread when that Message is no longer available. Your draft, attachments, quotes, and unsent input stay in the Chat, and focus returns to a stable Chat control instead of opening the keyboard.

Only the User who authorized a process and still reads its Conversation can read its coding conversation. A Computer's owner and a Space administrator do not gain that access. A conversation's history includes only turns from the same Bot, the same Group Thread (or the Chat), and the same authorized Conversation; concurrent overlapping sessions with the same session identifier are not joined. When a finished conversation's stored record lacks an instruction or reply and its Computer is online with transcript history support, the Space reads the bounded slice of that turn from the Computer's local coding-agent transcript and stores it only after redaction checks pass: within 30 minutes of the exit it verifies the same launch rules and Vault values, and after 30 minutes, when launch rules are no longer kept, it applies the current and historical Vault values for that User and Computer. An unverifiable redaction check fails closed; a Computer without that support leaves the honest empty or no-reply state. A record proven to have no transcript turn, or an older quick retry with no reply that was re-run within two minutes under the same title or input, is folded out of the stitched history without deleting its row, and opening that process directly still shows it. Revoking a grant or losing access to the Conversation removes the text and the copy and stop actions.

A Bot's `process_start` tool can keep a background process alive after its Run ends, including a Subagent delivery, and running `notify_on_exit` processes hold a bound Board Task open until their wake settles. On a granted Local Computer a background process may start and wake the Bot only while the grant still holds, the Container is the owner's own solo one, and the Run does not rely on a one-Run-only consent; its wake follows that machine's policy like the owner's 1:1 Chat, and an SSH Computer keeps no background process. `neha computer process` reaches the same background processes from the CLI. The Space applies the privacy rule: only the User who authorized a process and still reads its Conversation sees its label, command, working directory, and terminal. A Computer's owner sees the resource line of another User's process, and Space administration adds no privilege. Revoking a grant, or a solo Group or Board gaining another person, stops the background processes kept on granted Computers; Home Computer processes keep running. Exited background-process metadata (working directory, command summary, and session identifier) stays readable in `process list` for 7 days while the Computer keeps live output buffers for 30 minutes; captured coding conversation snapshots stay readable until their owning Conversation, Bot, Computer, or User is deleted.

List the background processes you may see:

```bash
neha computer process list
neha computer process list --computer "$COMPUTER_ID" --chat "$CHAT_ID"
neha computer process list --chat "$CHAT_ID" --thread "$THREAD_ID"
```

Each line gives the session id, the Computer's and Bot's short ids (their last eight characters), the status, the label or command, the exit code, and what you may do with it. A running process shows `exit -`, and an exited one shows `exit -` when its exit code was not recorded. The last field is `inspect, stop`, `inspect`, `stop`, or `-`. A redacted row shows `[redacted]` in place of the label or command and names no Chat, command, or working directory.

`--computer`, `--chat`, and `--thread` narrow the list, and you may combine them; the Space applies all. A Thread filter needs its Group, so pass `--chat` with `--thread`. `--json` prints the full `BackgroundProcessListResult`, including the full Computer and Bot ids, the Chat and Thread, the label, the command, the working directory, whether the process runs a terminal, and whether a silence watch is armed. Use it when a script needs an exact value.

Read one background process's output:

```bash
neha computer process show "$COMPUTER_ID" "$SESSION_ID"
neha computer process show "$COMPUTER_ID" "$SESSION_ID" --stream
```

`show` prints the logical lines of a terminal screen exactly; soft-wrapped rows are joined, and trailing blank rows are dropped. Without `--screen` or `--stream` it reads the process's shape first: a process that runs a terminal shows its screen, and one that runs over pipes shows its output stream. `--screen` on a process that runs over pipes is refused, and the refusal names `--stream`.

`--stream` prints the raw retained output exactly: the newest stdout bytes, then the newest stderr bytes, up to the newest 16 KiB, so a long run shows its recent output rather than its start. It writes notes about bytes the Computer dropped and the end of the retained output to stderr, so stdout stays clean for a script. `--stream` reads any process, while `--screen` names the screen view explicitly for a process that runs a terminal; the two cannot combine. `--json` prints the full `BackgroundProcessSnapshot`, including the stdout cursors, the screen geometry, and whichever view the command read.

Stop a background process:

```bash
neha computer process stop "$COMPUTER_ID" "$SESSION_ID"
```

A successful stop prints `Stop requested for <session-id>.`. The User who authorized the process, the Computer's owner, and the Bot's owner after the User's Bot access was withdrawn may stop it. A background process that already exited reports the same success. A caller without that authority gets the Space's refusal, and `neha` exits 2. `neha computer list` prints full Computer ids, and `process list` prints the session ids to pass to `show` and `stop`.

After a User stops a running background process, its Conversation wake reports that a User stopped it and tells the Bot not to restart it unless asked; the session closes, so `process_read` can no longer read it. The ended row stays in `process list`, so its session identifier remains visible; `process list --json` also keeps its working directory.

## While the machine is offline

A Local Computer is online while its daemon holds the channel to the Space. A process-local Hosted Computer is always online because it runs in the Space process. A worker-backed Hosted Computer is online only while its worker's channel is up; it may be asleep between runs. If a Computer is offline, `neha computer list` says so. A Message still reaches the Model; a Local Computer tool answers offline, and a worker-backed Hosted Computer wakes on the first Computer tool.

An SSH Computer is Ready before its first connection and after an idle connection closes, Connected while a connection is open, and Unreachable after an attempt fails. Its status names the reason to its owner, while a reader who does not own it sees only that the host could not be reached. An action on an Unreachable SSH Computer fails and names the reason.

A worker-backed Hosted Computer wakes when a Computer tool, Hosted Watcher check, Watch, or Wake needs it, and stops after an idle period with no such demand. A check no user drove leaves a shorter idle window than interactive work; the operator chooses both windows and whether a Computer stays awake, and [Run a Space in containers](container.md#hosted-computers) covers the settings. A Computer Action already in flight when the worker stops is recorded as failed or unknown; a purely textual Run continues, and its next Computer tool wakes the worker again.

On a worker-backed deployment, open a Hosted Computer in **Settings → Computers** to rename, wake, stop, or set its screen size; `neha computer update <computer-id> --screen-geometry standard|hd` sets the same size from the CLI. The screen size is **Standard** (1280×800) or **HD** (1920×1080) and applies to every Bot Screen on that Computer, including the worker-backed Default Computer; a process-local Hosted Computer has no Screen and offers no size control. A change resizes the running Screens, and each Bot takes a fresh screenshot before its next screen action. The Computer must be awake: the Space records the new size only after the Computer confirms it applied it, and a refused or unanswered change keeps the previous size and reconnects the Computer so it restates that size before actions resume. Wake an offline Computer before changing its size. Choose a Bot there to open its Chat and Screen. You can delete a Hosted Computer only after its Bots move off, and the Default Computer is never deleted. The Operator sets `NEHA_HOSTED_COMPUTERS_PER_USER` and `NEHA_HOSTED_COMPUTERS_PER_SPACE` as defaults; an Admin may override both quotas in Settings → Computers → Hosted Computers. An Admin also reads every Hosted Computer and can force-stop its Worker from that section. A force stop ends the Runs working on that Computer (they are recorded cancelled) and releases its screens before the Worker stops, so the stop is not undone by their demand; it changes nothing else. [Run a Space in containers](container.md#hosted-computers) covers the settings.

Paired Local Computer daemons and their Space work together across the supported compatibility window, gating each feature by the versions that support it, and a Local Computer refuses remote downgrades. Worker images must match the Space and Supervisor.

A background process survives the Run that started it and the channel it started on. While the daemon holds no channel, the process keeps running and its exit or silence wake waits in the daemon's bounded event buffer. On reconnect the Computer sends a synchronization frame first: metadata and read cursors for every Background process it still holds, never their output. The Space then catches up the buffered notices, and a Background process the Computer no longer lists is treated as ended. A restart of the daemon itself ends its Background processes: a new daemon process gets a new identity, so stale process ids can never collide with the old ones.

`neha chat send` waits up to 180 seconds for the run to end. If the run is still queued, the command stops with `the run did not end within 180s`, and the Message and its run stay in the record.

When the daemon starts again with `neha computer run`, it reconnects. A Computer tool never waits for an offline Local machine: it answers offline. Only an already approved Local action or Local Automation stays queued and resumes when the machine returns. Read the Chat later for the reply; do not send the same Message again. `neha chat list` names the Chats, and `neha chat read <chat-id>` shows their Messages.

If the connection drops while an action runs, the Space records that action as unknown and fails the run. The Bot tells the Chat that it lost its Computer. The run does not resume.

If the Space itself stops while a run works, the next start continues the run from its record. A Local Space waits briefly, up to 20 seconds, for in-flight work to reach a safe point before it stops for an update or restart; the Desktop app asks it to stop gracefully on every platform, including Windows, and force-kills the process tree only if that wait expires; a second Ctrl-C still stops it at once. Completed steps replay into the Model's context; an action that started and never returned is never run again: a `write_file` on the Home Computer is checked against the file on disk; for other routine built-in actions without a high-risk or external-taint gate, the Space records the unfinished action as `unknown`, skips remaining unstarted calls in that step, and lets the same Run continue once (bounded against restart loops and long outages) so the Bot inspects the current state before acting or asking the User. High-risk actions, external MCP calls, stale outages, and repeated restarts still pause and fail the Run with its result unknown so the User can review and continue. A step whose Model reply never arrived is called again from its start; that call may be billed twice even though the Space did not keep its usage. A recovered continuation can still fail if its Provider is unavailable. The Bot answers once, and no recorded action runs twice.

A run recorded before the Space recorded a Local execution policy continues under the policy its record resolves to: a machine the owner already allowed keeps Run directly, and every other machine starts at Ask once. A run whose record names a working directory from before the Space marked one writable does not continue: the Bot asks you to send the message again.

The machine ends the command it was running when the channel drops. macOS cleans up the process group and children it has observed. A child that leaves the group and loses its parent before an observation can remain running.

## Troubleshooting

| Symptom | What to do |
| --- | --- |
| `pair` asks for a Space URL | Pass `--space <url>`, or sign in from the CLI so it can ask the Space for a ticket. |
| `pair` stops before printing a Computer | Read the error it prints. A ticket that expired or was used, a working directory it cannot create, and a Space it cannot reach are the common causes. |
| `pair` returns 403 for a Space that looks local | The URL is loopback, but the Space is reached through a container proxy, so its local-ticket route refuses the machine. Run `neha computer pair --space <url> --pairing-code` and approve the printed code. |
| `pair` or `computer run` reports an older pairing | The old `~/.neha/computer.json` blocks both commands while it exists. Delete it, or move it into storage the machine's Bots cannot read, then run `neha computer pair`; the new pairing goes in `~/.config/neha/computer.json`. Any copy may still hold a valid credential, so keep it private. |
| `computer run` refuses `--working-dir` | The machine is paired with more than one Space, so one directory cannot be the working directory of all of them. Pass `--space <url>` with `--working-dir`, or give each Space its own root. |
| `computer run` reports the pairing belongs to another Space | `NEHA_DESKTOP_SPACE_URL` names an origin the running pairing does not have exactly, or several Spaces are paired without `--space`. Start the Space explicitly with `--space <space_key>`; the desktop must also update the saved `space_url` when a Local Space's port changes. |
| `computer pairings` lists nothing | The machine has no saved pairing. Run `neha computer pair`, or check that `NEHA_COMPUTER_HOME` names the directory the daemon uses. |
| A `computer list` working directory is empty | An older pairing recorded no path for the Local Computer; it fills in once the daemon connects and reports the root. `neha computer run` prints the real root. |
| A run fails because the working directory is missing | The drive or mount point that holds it is disconnected or inaccessible. Reconnect it or choose another working directory in **Settings → Computers**; the Computer never falls back to another path. An ordinary deleted folder is recreated before the next Run. |
| `computer update --working-dir` refuses a path | The path is relative, contains `..`, names a drive or filesystem root, lies in Neha's configuration directories or `NEHA_HOME`, or nests another paired Space's working directory. Choose another directory; the Local Computer must be online to apply the change. |
| `bot create` or `bot move` refuses an exclusive Computer | The Computer already has a Bot. Make it shared with `neha computer update <computer-id> --shared`, or choose another Computer. |
| `computer update` refuses `--exclusive` | More than one Bot uses the Computer. Move a Bot to another Computer first. |
| An older record uses `real` or `managed` | An old `real` Computer reads as Local and an old `managed` one as Hosted. No action is needed. |
| `pair` or `computer run` reports the working directory is inside the configuration directory | The configuration directory is `~/.config/neha` by default, and a working directory root inside it is refused. Pair again with `--working-dir` outside that directory. |
| `chat send` stops with a run waiting for approval | Answer the card in a terminal, or use `neha approval allow <approval-id>` from the ids it printed. [Approvals](approvals.md) covers it. |
| `chat send` stops with a run waiting for a Question | Send another Message in that Chat or Group to answer it, or use `neha question answer <question-id>`. `neha question skip <question-id>` continues without an answer Message. |
| The ticket is not valid | A ticket lasts one pairing and one Space start. Restart the Space, then run `neha computer pair` again; a signed-in CLI can also ask for a ticket when no ticket file is present. |
| A file tool reports the path is hidden from this Computer | The path is inside Neha's own configuration directory, which the built-in file tools refuse. The shell runs with your rights, so it can still reach the path if you really need that. |
| The daemon stops after pairing | Check the error it prints. A Local Computer no longer needs `bubblewrap`; a missing sandbox package affects only a Hosted Computer on the Space's machine. |
| `bot create` or `computer create` fails because a Hosted Computer cannot start | The Space machine needs a working `bubblewrap`. Install it; for a Bot, pairing this machine and running `neha bot create <name> --computer local` is the alternative. |
| A Bot on a Hosted Computer says it could not start its Computer | `bubblewrap` on the Space machine is missing or broken. Install it and check the sandbox as above; the run fails instead of starting. |
| `computer reset` reports a run in progress | A queued, running, or waiting run blocks the reset. Wait for the run to end, then run `neha computer reset <computer-id>` again. |
| A Computer shows offline | The daemon is not running, or it lost the Space. Start it with `neha computer run` and check its terminal; a reconnect prints a `computer.connect.failed` event on stderr. In the desktop app a dropped daemon retries on its own; if the Space refused this computer's pairing, remove it from the Space and add it again, or quit and reopen Neha to start its daemons. A daemon outside the supported compatibility window cannot run work: update Neha on that machine or the Space, then reconnect. |
| A command fails with a permission error | A Local Computer runs as your own operating-system user, so it has exactly your rights. Check the file's owner and permission, or run the same command yourself to compare. |
| Application tools are missing | Local app control is an experimental feature (`local_app_control`, off by default): enable **Local app control** under **Settings → Experimental features** (or run `neha feature enable local_app_control`) first. Then install the pinned DSH Computer Use helper at `<computer home>/dsh-cua/0.4.0-alpha.1/` on macOS or Windows x64, or the pinned `agent-desktop/1.4.1/` CLI on Linux, Windows arm64, or as a fallback, and grant the required operating-system permission. For a denied Accessibility or Screen Recording permission on an online owner Local Computer, use **Request permission** or **Open settings** in **Settings → Computers**, then refresh the permission list; a later observation of the grant opens app control without reconnecting. On Windows, unlock and sign in; app control recovers automatically without restarting or reconnecting Neha, and if it still does not recover after unlocking, restart Neha. A Hosted Computer does not offer these tools. |
| An application ref is stale | The window or process changed, or a newer `app_observe` replaced the observation. Run `app_windows` and `app_observe` again. |

[Building and verification](building.md#a-computer-sandbox) shows how to install `bubblewrap` for a process-local Hosted Computer.

## Limits

- A Local Computer paired to a Hosted Space can be revoked but not deleted; the Local Space's own machine cannot be unpaired. Re-pairing this machine's recorded default resumes it, while any other record stays offline and a new Computer takes the pairing.
- An SSH Computer can be deleted, and its sealed credential goes with it. The Space refuses Delete while a Bot, a Grant, or a Run still uses it, and a User may own at most 20.
- One machine may serve several Spaces. Each has its own pairing entry, Local Computer, and working directory root; `neha computer unpair --space <url>` forgets one entry, and one Space's revocation leaves the others serving.
- Moving a Bot does not carry its files: a Local or Hosted Computer keeps a working directory, and the new one gives the Bot a folder of its own, using the name locked at creation; an SSH Computer creates nothing and uses its login or default remote directory. In a Cluster deployment with S3 storage and archiving enabled, a Hosted Computer's silent working directory is archived and restored automatically; saving or restoring one by hand is not available.
- A Hosted Computer in a Local Space still runs only in the Space process. The containerized Hosted Space runs it in a Worker; a Local Computer never does.
- An SSH Computer has no Screen and no working directory. A Bot there runs with the remote account's own rights, and a read-only one refuses every action that runs or writes.
- There is no client command to start, stop, or delete a Hosted Computer, and no on-demand stop for a process-local one. A worker-backed Hosted Computer wakes on its first Computer tool and stops from its idle setting; the Supervisor is internal. A provider-backed Hosted machine is not specified yet.
- A worker-backed Hosted Computer has a Screen and a browser of its own, which its User can watch and take control of ([Screen](screen.md)); a process-local one has neither. A Vault entry reaches a Bot's shell and skill scripts on a Hosted Computer, and the file tools receive no Vault value.
- A Hosted Computer runs its sandbox actions without asking unless an Ask rule names one; [Approvals](approvals.md) covers the gate for an action it runs.
- An independent human reviewer of approvals is not available.
- A background process's terminal is a read-only snapshot. A Computer's owner can stop another User's process but cannot read its terminal, label, command, or working directory.
- The desktop app starts this computer's Local Computer when you start **This computer** and sign in to the Local Space, and keeps every Space you added this computer to online while it runs; quit Neha to take this computer offline. Its first action asks for your consent in Chat, and its [execution policy](#the-execution-policy) can be changed at any time.
- Local application control's automated Linux/control-plane coverage and app fallback tests are recorded in the PR evidence, but a live Hosted-worker screen/noVNC run still needs a Hosted Deployment with a Docker worker, and real-machine acceptance is still pending for the DSH Computer Use helper (macOS 14+ and Windows 11 x64) and for the `agent-desktop` fallback on Windows arm64 and older macOS. Background operation, macOS TCC responsible-process behavior, permission guidance, key chords, single-window screenshots, `USER_ACTIVE`, self-process exclusion, held-input release on exit, and the Windows named-pipe helper lifecycle must be checked on physical machines for each supported launch path.

## Use an installed coding-agent CLI

An installed coding agent is ordinary software on the Computer, like `git` or a compiler. Any Computer with `process_*` sessions—Local or Hosted—can run an installed `dsh`, `pi`, `claude`, `codex`, `agy`, or `opencode` CLI: a Local Computer runs natively as your own user with your machine's `git` checkout, toolchains, Keychain or file credentials, and proxy settings, while a Hosted Worker runs in its container with user-space tools installed under `$HOME` automatically on `PATH` and its built-in browser able to inspect `http://127.0.0.1:<port>`.

The Bot runs the CLI in its shell or through the `process_*` tools, the same way you would. When the CLI is not installed, the Bot installs it as a person would, or asks you to install it and sign in. A Hosted Computer runs only the tools its worker image or its working directory provides. Running a CLI needs no plugin; the optional built-in Coding plugin adds the `coding` Skill with installation, configuration, and usage guidance for these CLIs. The Bot reads a coding agent's scrubbed turn and session identifier with `process_read(view: "conversation")`; an exit wake carries that refined reply when the exit capture recorded one, and a coding-agent start whose command masks its exit code with a trailing command such as `; echo "EXIT=$?"` gets a non-blocking note.

The `coding` Skill also covers reaching a GitHub repository. The Bot first reuses the identity the machine already has — on a Local Computer, your `gh auth status` sign-in or `git` credentials — and asks for nothing more; a machine without `gh` installs it as user software or uses `GIT_ASKPASS` or an SSH remote. A Hosted Worker ships `git` and `gh` with no sign-in, so where the machine holds no credential the Bot collects a fine-grained GitHub personal access token with `request_credential` (Vault name `gh-token`, template `secret`, field `value`). The Vault passes it to the Bot's shell and `process_*` actions as `GH_TOKEN` and redacts it from every output ([Vault](vault.md#where-the-bot-uses-a-secret-value) covers the delivery). On an HTTPS remote the Bot runs `gh auth setup-git` (or uses `GIT_ASKPASS`), so `git` clones and pushes with `GH_TOKEN`; an SSH remote uses the Vault `ssh` key instead. It never puts the token in a remote URL, `.git/config`, or any other plaintext file; on a blank Hosted Computer it sets `git user.name` and `git user.email` before the first commit. Work stays on a feature branch and is delivered as a pull request or a draft pull request: the Bot does not force-push, does not push to the default branch, and does not merge a pull request until you confirm it.

[Approvals](approvals.md#when-a-bot-asks) covers when the Local Computer asks before one of those commands.
