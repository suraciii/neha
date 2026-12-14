# Computers

A Computer is the machine a Bot's actions run on: a Hosted Computer the Space provides, a Local Computer a User controls, or an SSH Computer the Space reaches over SSH. Every User receives a Default Computer, and a new Bot starts on it unless its owner names another Computer. It is normally a shared Hosted Computer; on a Local Deployment that provides no Hosted Computer, the Owner's Default Computer is the machine running the Space, recorded before any daemon pairs.

This guide creates and shares Hosted Computers, adds and deletes SSH Computers, and pairs the machine that runs a Space as a Local Computer. It follows [Quick start](quickstart.md), so the Space, its Admin, a Provider, and a Chat already exist.

This guide pairs the machine that runs the Space through its local ticket, and a machine on another network, or a containerized Space on this one, through a pairing code. One machine may serve several Spaces at once. A public Space needs a public https origin and a proxy in front of it; [Deploying a Space](deploying.md) covers that.

## What you need

- A machine with the Neha CLI. [Building and verification](building.md) covers the build. The examples use `target/debug/neha`.
- `bubblewrap` on a Linux machine. A Local Computer runs each shell command in a sandbox it starts, unless the Bot has full access, and a Local Space needs it for a process-local Hosted Computer too; the file tools check their own paths. A Windows Local Computer uses its restricted-token write fence instead. A containerized Hosted Space uses its worker containers instead. [Building and verification](building.md#a-computer-sandbox) covers the install.
- A Space the machine can reach: `http://127.0.0.1:7337` when the Space runs on the same machine, or the Space's public `https://` origin when it runs elsewhere.
- A CLI signed in to the Space for commands such as `computer list`, `computer create`, and `bot create`, and for the HTTP fallback that asks for a ticket; pairing from a startup ticket file needs no sign-in. [Quick start](quickstart.md#join-as-the-space-owner-from-the-cli) covers `neha join`.

## Pair the machine

Start the Space with `neha serve` and keep it running. A Space that has a Space Owner already prints the command that pairs this machine:

```text
Pair this PC: neha computer pair
```

Run it in another terminal:

```bash
target/debug/neha computer pair
```

No pairing code is entered. The command reads the startup ticket the Space wrote under this machine's Neha configuration directory, or, when there is none, asks the Space for one with the signed-in CLI. It then asks for confirmation:

```text
Pair this Computer with the Space at http://127.0.0.1:7337? [y/N]
```

Answer `y`, and it prints the Computer. If this machine already has a recorded default Local Computer, the pairing resumes it instead of creating a second one:

```text
Paired Computer <computer-id> with http://127.0.0.1:7337.
```

The command writes the machine's configuration and stops. Start the daemon, which connects out to the Space:

```bash
target/debug/neha computer run
```

Keep that terminal open. The Space shows the Computer as online while the daemon runs, and the run prints the Workspace root it serves.

A machine may serve several Spaces. Each `computer pair` adds or updates one entry in the machine's pairing file, and `neha computer run` with no `--space` serves every entry on its own channel: each Space gets its own Local Computer, its own Workspace root, and its own reconnect, so one Space going away leaves the others online. Pass `--space <url or stable key>` to `computer run` to serve only that Space.

`Neha.app` starts the daemon for the Space it is showing with the `NEHA_DESKTOP_SPACE_URL` environment variable. That variable is an origin assertion, not a selector: it never changes which pairings `computer run` serves. When the run serves exactly one Space, its saved URL must have the same origin (scheme, host, and port) as the variable; otherwise the run refuses and says so. A machine paired with several Spaces must name one with `--space`, and the desktop passes `--space <space_key>` for the Space it shows; after a Local Space restarts on a new random port, the desktop updates that pairing's saved `space_url` before starting the daemon.

Physical control of a Local Computer is exclusive across every daemon of the same operating-system user/session, even when they keep pairings in different configuration directories: the desktop app's private Computer home and a CLI `NEHA_COMPUTER_HOME` still name one physical screen. A Space that takes control holds one machine-wide lock until the screen is released: `~/.cache/neha/machine-control.lock` on Unix (with the directory 0700 and the file 0600), `~/Library/Application Support/Neha/machine-control.lock` on macOS, and `%LOCALAPPDATA%\Neha\machine-control.lock` on Windows. Every Bot screen or application action holds that lock for the action's duration. When the user home is unavailable on Unix, the daemon refuses to offer physical control instead of choosing another path. While another Space owns the machine, a second control request is refused and its Bot's screen and application actions wait; the user asks for control again after the owner releases. A different `NEHA_COMPUTER_HOME` selects a different pairing table, not a different machine.

`neha computer pairings` lists the Spaces this machine serves, one per line: the stable Space key, the Space URL, the Computer id, and the Workspace root. `neha computer unpair --space <url>` forgets one pairing and leaves the rest; stop `neha computer run` first, because a running daemon keeps serving the Space it loaded.

The ticket admits one pairing for one Space start and expires after 10 minutes. A Space with a Space Owner writes its startup ticket as one file per Space under the machine's Neha configuration directory, with mode 0600, which granted mode hides from Bots.

Each Space's ticket sits at `$XDG_CONFIG_HOME/neha/spaces/<space-key>/local-computer.ticket`, or `~/.config/neha/spaces/<space-key>/local-computer.ticket` when `XDG_CONFIG_HOME` is not set; on Windows it is under `%LOCALAPPDATA%\Neha\spaces`. `computer pair` scans `spaces/` and pairs the Space whose URL its ticket names; `--ticket-file` names another file. When no ticket file exists, a signed-in CLI asks the Space that saved its session for one, so only that fallback needs a signed-in CLI.

The Computer belongs to the User the ticket names: the Space Owner for a startup ticket, or the signed-in User who asked for one.

Update a Space before the machines paired to it: a Space accepts a daemon one version older, so a newer daemon connects only after the Space update.

Run `neha computer pair` again if the ticket expired or was used, and restart the Space first if it wrote the old one. Pass `--yes` to skip the confirmation, `--space <url>` to name the Space address, and `--ticket-file <path>` to name another ticket file. A local ticket names this machine's Space, and the fallback calls only the Space that saved the CLI session. Pairing this machine with the same Space again resumes its recorded default Local Computer, so the Bots already on it keep their Home; any other paired machine keeps its own entry.

### Run a Linux server as a Local Computer service

A headless Linux server joins a Space as a Local Computer when the Space can
reach it outbound but the server has no desktop session. The same machine may
also be a Local Computer for a Space elsewhere; the daemon dials the Space, so
no inbound port or public SSH listener is required.

Install the CLI and the sandbox once, as the account that will serve the
Computer. Use the prebuilt Linux archive from the release, or build a checkout:

```bash
# Prebuilt archive: extract it and install the binary it contains.
sudo install -m 0755 neha /usr/local/bin/neha

# Or from a checkout (installs the binary and the browser client):
python3 scripts/install.py --prefix /usr/local

# Debian/Ubuntu; use the distribution's bubblewrap package elsewhere.
sudo apt-get install -y bubblewrap
```

There is no separate `--service` switch: `neha computer run` is a foreground
process, and the systemd unit below is the service wrapper.

Pair once, as that same account and with the same `NEHA_COMPUTER_HOME` the
service will use. Pairing needs the Space owner's approval or a startup ticket:

```bash
sudo -u neha env NEHA_COMPUTER_HOME=/var/lib/neha-computer \
  /usr/local/bin/neha computer pair --space https://neha.example.com
```

Keep `/var/lib/neha-computer` writable by `neha` and private to it; it holds the
pairing table and the machine's ticket, not the Bot files. The daemon is the
long-running half. Under systemd, put those same values in a unit so the
service receives exactly the pairing it was given:

```ini
[Unit]
Description=Neha Local Computer
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=neha
Environment=NEHA_COMPUTER_HOME=/var/lib/neha-computer
ExecStart=/usr/local/bin/neha computer run --space https://neha.example.com
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now neha-computer.service
journalctl -u neha-computer.service -f
```

The daemon is a foreground process, not a self-daemonizing one: the service
manager is what keeps it alive, restarts it after a crash, and stops it on
shutdown. Use a user unit with `loginctl enable-linger neha` when a system unit
does not fit the host's policy. A unit that runs `neha computer run` must not
run `neha computer pair` as well; pairing is a one-time interactive step.

Linux without a desktop still has no screen, application, or browser tools.
File and shell tools work; the Bot's shell runs in the bubblewrap sandbox for a
granted-mode Local Computer. A server that already runs an SSH daemon may use
an [SSH Computer](#add-an-ssh-computer) instead; that path installs nothing on
the host and does not need the daemon.

## Pair another machine

A Space with a public `https://` origin pairs a machine on another network through a code. On that machine, name the Space:

```bash
target/debug/neha computer pair --space https://neha.example.com
```

The command shows the Space and, after confirmation, a pairing code:

```text
To pair this Computer, sign in to https://neha.example.com and enter code 7K3M-9Q2X (expires in 15 minutes).
Waiting for approval...
```

Sign in to the Space on any client. In **Settings → Personal → Personal Computers**, choose **Add a computer** and the pairing option. That view holds the copyable pairing command and the code field. You can also enter the code with `neha computer add <code>`. The machine polls the Space and saves the pairing when a signed-in User approves it, then prints the new Computer:

```text
Paired Computer <computer-id> with https://neha.example.com.
```

The Computer belongs to the User who entered the code. The code is shown as `XXXX-XXXX`, expires after fifteen minutes, and can be entered with or without the dash. A Space on another machine must use a public https origin for this path; a remote `http://` origin is refused before any secret leaves the machine. A local ticket is never used, and no saved session token is sent to that origin.

The same code flow serves a containerized Hosted Space on this machine. A Space in a container or behind Caddy is reached through its proxy, so the request does not arrive from loopback and the Space's local-ticket route refuses it. Pass `--pairing-code` to choose the code flow even though the URL looks local:

```bash
target/debug/neha computer pair --space https://localhost --pairing-code
```

Use the flag for `https://*.localhost` and `http://127.0.0.1:<port>` too when they front a containerized Space; it changes no trust, because the Space still asks a signed-in User to approve the printed code. [Run a Space in containers](container.md) covers the deployment.

Start the daemon with `neha computer run` after the pairing. It connects to the Space's public origin over `wss://`, and the Space gives a Bot's shell commands that same origin, so `neha file get` and `neha chat send --file` work from the Bot's machine.

Run `neha computer pair --space <origin>` again if the code expired, or approve a fresh code from another client. A used or expired code answers no poll.


The machine keeps its pairings in one protected configuration file, `~/.config/neha/computer.json`, with mode 0600. `$XDG_CONFIG_HOME/neha` replaces that directory when `XDG_CONFIG_HOME` is set, and `NEHA_COMPUTER_HOME` replaces both. Version 2 of the file holds one entry for each Space, with the Space's stable key, URL, Computer id, token, and Workspace root; an older single-Space file is read and upgraded on the next write without moving that Space's Workspace. A new Space gets its own root under `~/.neha/computer-workspaces/<slug>` (Windows `~/Neha/computer-workspaces/<slug>`); pass `--workspace <directory>` to `computer pair` to choose another. Two Spaces may not share a Workspace root or nest one inside the other, and no root may be inside the configuration directory; pairing and `computer run` refuse such a layout.

## Revoke a machine

In **Settings → Personal Computers**, open a Computer to see its permissions and the Bots that use it. A paired machine stays in the list while offline. When names match, the short suffix identifies the machine; you can give a Local Computer a nickname in this browser without changing its name on the Space.

Choose **Unpair computer** or run `neha computer revoke <computer-id>` as its owner. This applies to a machine paired to a Hosted Space, or a second Local Computer the owner added. The Local Space's own machine is its execution environment and has no Unpair action. The machine leaves Personal Computers and can no longer be selected for a new Bot or grant. Its daemon drops that Space's connection and stops retrying when its next reconnect is refused. The daemon keeps serving the machine's other Spaces. Existing Bots keep chatting, but tools on that machine answer offline.

Revocation is not deletion. The Computer record, its Workspace, and Bot assignments remain; `neha computer list` still includes the offline record. To withdraw an existing additional grant, open the Bot's **Advanced settings → Computer & permissions**. A saved approval rule does not grant access to a Computer by itself. If the selected Computer loses its pairing or the Bot loses access while you are writing a rule, choose a target again before saving.

An older Neha kept its pairing in `~/.neha/computer.json` and its Workspaces in `~/Neha`. While that file exists, `computer pair` and `computer run` refuse; the old file and the old Workspaces are not read or moved. Delete the old file, or move it into storage that the machine's Bots cannot read, then pair again; the old Workspaces stay where they are. Storage outside the machine is the safe place for a copy.

The old file may still hold a valid credential. Renaming it in place does not hide it from the machine's Bots, so keep any copy private.

Re-pairing this machine's recorded default Local Computer resumes it, so its Bots stay where they are. Re-pairing any other record adds a new Computer; the Bots on the old one stay bound to it, and their directories and queued work stay there. Move a Bot to the new Computer with `neha bot move`; [Moving a Bot](#moving-a-bot) covers the details.

## Create a Bot on a Computer

List the Computers you own:

```bash
target/debug/neha computer list
```

Each line gives one Computer's id, name, kind, sharing, state, and workspace. The kind is `local` for a paired machine and `hosted` for one the Space runs; the sharing is `shared` when any of the owner's Bots may use the Computer and `exclusive` when it is limited to one Bot:

```text
<computer-id>  Space Computer    hosted  shared  online  $NEHA_HOME/spaces/<space_id>/workspaces/<computer-id>
<computer-id>  Computer          local   shared  offline
```

Every User owns a Default Computer. On a Space that can provide Hosted Computers it is the shared Hosted Computer named `Space Computer`; it appears in the list once the Space has created it, which happens the first time a Bot needs one. On a worker-backed Space, open **Default Computer** in **Settings → Personal Computers** to wake or stop it. **Settings → Space Computers** shows it in the Admin's Hosted Computers list.

When a Local Deployment can provide no Hosted Computer, the Owner's Default Computer is a Local Computer recorded the first time Neha is offered. The desktop app starts and pairs this machine whenever its Local Space opens, without a `neha` command on `PATH`; there is no separate Connect or Stop step. The Bot's Chat works before the daemon connects, and Computer tools answer offline only until it does.

Put your Local Computer's id from the list above in `COMPUTER_ID`, and create a Bot on it:

```bash
COMPUTER_ID="<the id of your Local Computer>"
target/debug/neha bot create Runner --computer "$COMPUTER_ID"
RUNNER_ID=$(target/debug/neha bot list | awk '$2 == "Runner" {print $1; exit}')
```

`--computer` takes `local`, `hosted`, or a Computer id:

| Value | What happens |
| --- | --- |
| `local` | The owner's Local Computer; with several, the earliest one recorded, which may be an old or offline machine |
| `hosted` | A new exclusive Hosted Computer for this Bot |
| A Computer id | The Computer with that id that the owner owns; a shared Computer takes another Bot, and an exclusive one that already has a Bot is refused |

A Local Computer's workspace column is empty when the Space recorded no path for it; a Local Computer paired with `computer pair` records none, and `neha bot show` then omits its Workspace line. For a Hosted Computer, `neha bot show` prints the Computer's Workspace root, and the Bot starts in a directory of its own inside it: `$NEHA_HOME/spaces/<space_id>/workspaces/<computer-id>/<bot-id>`. The root that `neha computer run` prints as `Workspace root:` is the one its actions use on a Local Computer.

Without `--computer`, a new Bot starts on its owner's Default Computer. `--computer hosted` creates a new exclusive Hosted Computer for this Bot. `--computer local` names your paired Local Computer, and a Computer id names any Computer you own.

Ask the Bot to work and check where the work ran:

```bash
target/debug/neha chat send --bot "$RUNNER_ID" "pwd; echo hi > a.txt"
```

The first action on this Local Computer asks for approval in the Chat: the Bot waits until you Allow or Deny. Each Local Computer asks once for each Bot and User, so a Bot moved to another Local Computer asks again there. When you own the machine, the card also offers Always allow, which covers every Bot you have there. [Approvals](approvals.md) covers the card and the commands.

## The Hosted Computer

A Hosted Computer needs no machine of yours: it runs on the Space's machine. Every User receives a Default Computer; on a Space that can provide Hosted Computers it is the shared Hosted Computer they own by default. The Space creates it the first time a Bot needs one, and a new Bot starts on it unless its owner names another Computer. The Default Computer is shared across its owner's Bots on a Hosted Computer.

A Local Space and a desktop deployment run a Hosted Computer inside the Space process, fenced by `bubblewrap`. A containerized Hosted Space runs each Hosted Computer in a worker container instead; [Run a Space in containers](container.md) covers that deployment. The user-visible contract is the same: one Computer, one Workspace, and a channel that connects out to the Space.

The owner creates more Hosted Computers with `neha computer create`:

```bash
target/debug/neha computer create --name staging
target/debug/neha computer create --name team --shared
```

A new Hosted Computer is exclusive unless `--shared` says otherwise, so it accepts one Bot; `--exclusive` names that default explicitly. `neha computer update <computer-id> --shared` makes an exclusive Computer shared, and `--exclusive` keeps it to one Bot; the change to exclusive is refused while more than one Bot uses it. The Default Computer stays shared, and a Local Computer is always shared.

In a process-local Hosted Computer, the shell runs in a `bubblewrap` sandbox built from an empty root, with the machine's system directories mounted read-only. In a worker container, the container is the fence: the shell starts in the container, with no nested sandbox, and the worker's root filesystem is read-only.

Either way the Computer's Workspace root is where files persist, and the run starts in the Bot's own directory inside it, which is `HOME`. Bots on the same Hosted Computer can reach each other's directories. A process-local sandbox has its own process list, `/dev`, `/proc`, a fresh `/tmp`, and `/dev/shm`; a worker container has its own `/tmp` tmpfs and no nested process namespace beyond the container.

A shared Hosted Computer keeps a `shared` directory beside the Bot directories. Put files other Bots on the same Computer should use there, and every Bot's prompt names `../shared` for that purpose.

A process-local sandbox ends with the Space process. It cannot see the Space's record, its secrets, its File store, or another Computer's Workspace. Its network is the machine's, so it reaches the Space's loopback. A worker container also cannot see the record, secrets, File store, or another Computer's Workspace; it reaches the Space over the deployment's private network.

In a process-local Hosted Computer the folder holding the `neha` binary is mounted read-only at `/opt/neha-cli` and added to `PATH`, so `neha file get` and `neha chat send --file` work in the shell. A worker image provides the same commands at `/usr/local/bin/neha` — a link to its `neha-worker` binary, which serves `guide`, `file get`, `chat send --file`, `page save`, `board read`, `task list`, `task get`, and `thread read` for a Bot's shell — and the Space gives the worker's shell an internal Space address and the public `Host` it needs. The deployment sets those two values on the Space; neither is exposed to a client. [Send and receive Files](files.md#let-the-bot-take-and-deliver) covers them.

A Hosted Computer keeps one Workspace root in the Space's home, and each Bot works in a directory of its own inside it:

```text
$NEHA_HOME/spaces/<space_id>/workspaces/<computer-id>/<bot-id>
```

The Space creates that directory when the Bot first works there. A Space restart keeps the root and the directories, and no command is needed. A process-local Hosted Computer is not an independent image: the system directories are the machine's and read-only, so a system package cannot be installed.

A worker-backed Hosted Computer uses the worker image's operating system. It carries `curl`, `git`, `jq`, `unzip`, `file`, `sqlite3`, `rg`, `pdftotext`, `python3` with Pillow and openpyxl, and `uv`. The Workspace is writable and the system is not, so a package the image does not install cannot be installed either. A worker-backed Hosted Computer has a Screen and a browser of its own, which its User can watch and take control of ([Screen](screen.md)); a process-local one has neither. A Vault entry reaches a Bot's shell and skill scripts on a Hosted Computer, and the file tools receive no Vault value.

`neha computer reset <computer-id>` clears every Bot's directory in the Computer's Workspace: every file and folder inside the root is deleted, and the Workspace root stays. Only the Computer's owner can reset it, and only a Hosted Computer is reset.

A run that is queued, running, or waiting refuses the reset with a conflict until it ends. A second reset of an empty Workspace succeeds, and a reset restores no file.

A process-local Hosted Computer needs `bubblewrap` on the Space machine. Where it cannot start the sandbox, `bot create` and `computer create` fail and name `--computer local` as the alternative; they do not fall back. A containerized Hosted Space does not need `bubblewrap` in the Space image; its worker container is the boundary. The Space also refuses a Hosted Computer when `NEHA_HOME` would be inside a read-only system directory or the CLI directory, and when the Workspace path uses a symlink. A Bot's directory that holds a hard link, a symlink, or a special file fails its run until the Computer is reset.

## Add an SSH Computer

An SSH Computer is a host you hold an account on. The Space signs in to it over SSH itself, installs nothing there, and runs each action with that account's own rights and no Neha file fence.

An SSH Computer has no Screen, no folder grants, and no full access. It can be a Bot's Home Computer or a Computer Grant's target, and a writable one asks before every action that executes or writes there. A read-only one refuses every action that runs or writes, and still reads and lists files.

An SSH Computer is not a Vault entry. A Vault `ssh` entry stores a credential a Bot's shell or skill script uses, while an SSH Computer is a machine the Space reaches on its own. [Vault](vault.md#templates) covers the entry.

The host must be reachable from the Space. Where the Deployment refuses private endpoints, name a public address or one the Operator allowlisted; a private host needs a Local Computer on its network instead.

A Deployment that delegates tenant egress to an HTTP proxy refuses SSH Computers, because an SSH connection cannot use that proxy.

In **Settings → Personal → Personal Computers**, choose **Add a computer**, then the SSH option:

1. Enter a name for the Computer, then the host, port, and sign-in user, and choose **Check host**. The form shows the host key's SHA-256 fingerprint and the sign-in methods the host offers. The browser form starts the new Computer exclusive to one Bot; `neha computer ssh add` starts it shared.
2. Compare the fingerprint with the host's own key, then confirm it. No credential is sent before this step.
3. Enter a private key and its passphrase, or a password, then choose **Test sign-in**. **Add SSH Computer** becomes available once the sign-in and the SFTP connection both work.

The form takes an optional default remote directory for relative paths. It must be an absolute path such as `/srv/app`; leave it empty to use the login directory.

Editing an SSH Computer keeps the stored credential when the new credential is blank. A change of host or port asks you to confirm the new host key first.

Mark the Computer read-only to refuse `shell`, `write_file`, `run_skill_script`, and a write by `transfer_file` before any card. A read-only SSH Computer still reads and lists files. [Approvals](approvals.md#when-a-bot-asks) covers the card a writable one shows.

Open the Computer in **Settings → Personal Computers** to rename it, make an exclusive Computer shared, or delete it when no Bot lives there. The Space refuses deletion while a Grant or a Run still uses the Computer, and the confirmation says the stored credential goes with it.

The CLI creates and changes the same Computer:

```bash
target/debug/neha computer ssh probe ada@example.com
target/debug/neha computer ssh add ada@example.com --name prod --workspace /srv/app
target/debug/neha computer ssh update <computer-id> --read-only on
target/debug/neha computer delete <computer-id>
```

`neha computer ssh probe` checks a host without recording it, and prints the host key fingerprint and the sign-in methods. `neha computer ssh add` records the Computer only after it tests the host key and the credential.

`--fingerprint SHA256:...` answers the trust prompt for a script. `neha computer ssh update` changes one field per option, and a new host or port needs the new fingerprint. `neha computer delete` removes the Computer and its sealed credential.

An SSH Computer is shared by default, and `--exclusive` keeps it to one Bot.

The Space seals the credential in its own storage: no client shows it again and no Bot reads it. Deleting the Computer removes the credential, and so does the owner leaving the Space. A User may own at most 20 SSH Computers.

## Run Hosted Computers in local containers

A Local Space can run its Hosted Computers in containers on the same machine instead of inside the Space process. The Computer keeps the same record, Workspace, channel, and Screen contract; the container becomes the isolation boundary, so the Bot gets its own operating system and browser without seeing the machine's files. This is the `Worker` runtime of a containerized Hosted Deployment, driven by the local `neha supervisor` process instead of a deployment's Supervisor container.

It needs a Docker-compatible engine: Docker Engine on Linux, or Docker Desktop, OrbStack, Colima, or Rancher Desktop on macOS. The engine must offer Docker API 1.45 or newer (Engine 26.0). `neha supervisor` uses `DOCKER_HOST` when it is set; otherwise it probes `/var/run/docker.sock`, `~/.orbstack/run/docker.sock`, `~/.colima/default/docker.sock`, and `~/.rd/docker.sock` in that order. If no endpoint answers, or the daemon is older than API 1.45, it prints an actionable error and exits with status 2; it never starts a partial backend, and the Local Space keeps its process-local Hosted Computers.

The desktop app does not bundle or start a Docker Supervisor. For isolated, worker-backed Hosted Computers, prefer deploying a Hosted Space with `deploy/compose.yml` or Kubernetes; if you want to attach a local Supervisor to a CLI `neha serve` Local Space by hand, follow the steps below.

### Start the Supervisor

Generate one long random token and share it with the Space. Keep it out of shell history where you can; the desktop app passes it to the Supervisor in `NEHA_SUPERVISOR_TOKEN`, never on the command line, because another local account can read a process's arguments:

```bash
export NEHA_SUPERVISOR_TOKEN="$(openssl rand -hex 32)"
target/debug/neha supervisor
```

The command prints two lines; a desktop launcher parses both:

```text
supervisor: listening on http://127.0.0.1:8787
supervisor: bridge listening on http://127.0.0.1:8790
```

The control API binds `127.0.0.1` only. The bridge binds `127.0.0.1` on macOS, and the Docker bridge network's live gateway on Linux, where a Worker reaches it as `host.docker.internal`. `--bridge-bind` is checked against the platform: any loopback address on macOS and Windows, and only the actual network gateway on Linux. Another address — a wildcard, a public address, or another private LAN address — is a startup refusal, because the bridge forwards a token and must not become reachable from the network; on Linux a network that reports no usable gateway (or a wildcard one) is refused for the same reason. `--image` (or `NEHA_WORKER_IMAGE`) selects the Worker image, as a tag (`neha-worker:2026.12.1`) or a digest (`neha-worker@sha256:...`); the default is `ghcr.io/suraciii/neha-worker:<version>` for this CLI's version.

The first time a Computer needs its Worker, the Supervisor inspects the image and pulls it when it is absent. That is the only network access the local Supervisor makes besides the Docker API: the machine needs a route to the registry (GHCR by default) and enough disk for the image, which several Computers share. A pull is confirmed by inspecting the image again: a pull that fails, or one the engine still does not hold, answers the Computer with `502` and a readable reason, and creates no container (and no Workspace volume); the next attempt retries the pull. The container is created from the image id that inspection reported, not from the requested tag, so a tag that moves between the pull and the create cannot run an image the Supervisor did not verify.

### Point the Space at it

Start the Space with the Supervisor's address and token, the origin a container uses for the bridge, and the Host header a Worker presents:

```bash
export NEHA_WORKER_SUPERVISOR_URL=http://127.0.0.1:8787
export NEHA_WORKER_SUPERVISOR_TOKEN="$NEHA_SUPERVISOR_TOKEN"
export NEHA_BOT_SPACE_URL=http://host.docker.internal:8790
export NEHA_BOT_HOST=localhost
target/debug/neha serve
```

`neha serve` prints `Neha is listening on http://127.0.0.1:<space_port>`. Register that port once, after the Space is listening:

```bash
curl -fsS -X PUT http://127.0.0.1:8787/v1/local-space \
  -H "Authorization: Bearer $NEHA_SUPERVISOR_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"url":"http://host.docker.internal:8790","host":"localhost:<space_port>"}'
```

Until the registration arrives, `POST /v1/workers` answers `503` with `Retry-After: 1`, and the Space retries on its own. A new Bot then lands on a Worker-backed Hosted Computer. `neha computer reset` clears the Computer's Workspace volume; the Worker stays stopped until the next Run or Wake. A Local Space that names no Supervisor keeps process-local Hosted Computers.

Running the Supervisor changes where a Hosted Computer's actions run. It is not a pairing path: a Local Computer still pairs through the local ticket or `--pairing-code`, and the Supervisor never grants a container a Computer credential.

### What a Worker can reach

- The only mount is the Computer's own Docker named volume at `/workspace`. The Supervisor never mounts the machine's home directory, the Space's data directory, the Docker socket, or another Computer's Workspace.
- The root filesystem is read-only, `/tmp` is a non-executable tmpfs, every Linux capability is dropped, `no-new-privileges` is set, the Worker has no network port, and it does not restart by itself. Each Worker gets 2 vCPUs, 2 GiB of memory, 2048 processes and threads, and a 256 MiB `/dev/shm`; see the settings table below.
- The bridge forwards only the routes a Worker channel and the Bot CLI need: `/api/computer/socket`, `/api/computer/screen`, `/api/socket`, `/api/chats/*/files`, `/api/files/*`, `/api/bot/pages*`, `/api/bot/messages`, `/api/bot/files*`, `/api/bot/library`, `/api/bot/board`, `/api/bot/tasks*`, and `/api/bot/threads/*`. Every other route — including `/api/computer/ticket`, `/api/computer/pair`, `/api/computers/pair*`, `/api/login*`, and `/api/host/*` — is `403`, and a non-WebSocket upgrade is refused. WebSocket upgrades are proxied in both directions.
- The bridge requires a non-empty `Authorization: Bearer` on every request and forwards it unchanged; the Space decides whether the Worker token or a Bot's run token is valid. It stamps `Via: 1.1 neha-local-supervisor` and `X-Forwarded-For: <container address>` on every request and drops every forwarding header the caller sent, so the Space's local-ticket check refuses a request that came through the bridge even if a route were allowlisted.
- Every container and Workspace volume the local Supervisor creates carries `neha.local.supervisor=1`. Shutdown, Space cleanup, and volume removal filter on that marker, so a containerized Hosted Deployment running on the same Docker engine — whose Workers also carry `neha.worker=1` — is never stopped or removed by this Supervisor. A single Computer's Workspace volume is matched on that marker together with `neha.computer` and, for a hosted Space, `neha.space_id`, before the Supervisor mounts, clears, or removes it. A same-named volume this Supervisor did not create is left untouched: creating or resetting that Computer answers `409` with a readable reason instead of using the volume, and deleting the Computer removes only its own volume.
- When the Supervisor stops it stops every Worker it started for this Local Space, so a Worker does not keep retrying a bridge that has exited; their Workspace volumes survive, and the next start resumes the same files. It then removes the bridge network it created; if a stopped Worker still holds an endpoint, the next start reuses the network. While the container backend is unavailable (the Space was started with `NEHA_WORKERS_DISABLED=true`), a Hosted Computer keeps its recorded Docker Workspace: deleting it answers `503` with a retryable reason instead of guessing at a host directory, and succeeds once the backend returns.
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

## The Local Computer's Workspace and the write fence

On a Local Computer, each Space serves its own Workspace root. A Space paired now gets `~/.neha/computer-workspaces/<slug>` by default, where `<slug>` is stable for that Space (Windows `~/Neha/computer-workspaces/<slug>`); a version 1 pairing keeps its old `~/.neha/workspaces` root. `--workspace` on `computer pair` chooses another root for that one Space. The root holds one directory for each Bot, named by the Bot's id:

```text
~/.neha/computer-workspaces/<slug>/<bot-id>/
```

The directory is created when the Bot first runs an action. Every action of the Bot starts in its own directory, or in the directory `--cwd` names for that run: a relative path names a file inside it, and `pwd` prints it. The `Workspace root:` line from `neha computer run` names the root the daemon actually serves.

The file tools check every write path. In granted mode a run writes its own directory, the granted folders, and the `--cwd` directory it named, and a file written in that directory stays on the machine; a `..` climb or a symlink out is refused, and no file is created. The shell can also write in external directories that pass its fence checks. [File access and a run's directory](#file-access-and-a-runs-directory) covers a write outside that range and what full access changes.

In granted mode the file tools read the Bot's own directory inside the Workspace root, its granted folders, a selected toolchain, and the system's runtime directories (`/usr`, `/etc`, and the like, or `%SystemRoot%` and `%ProgramFiles%` on Windows). They do not read the machine user's home by default. On Linux a read follows a symlink as the machine user's own tools do, and the opened file's resolved path is then checked against the boundary, so a link cannot carry a read past it. On Windows a reparse point or hard link is refused, and the opened handle's final path is checked against hidden, denied, and protected roots. A FIFO or a device is not read.

In granted mode two sets stay out of reach even inside a granted folder. The Computer's own configuration directory holds the saved pairing and its token, and a list of user-sensitive places holds what a prompt injection wants: `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.docker`, netrc and registry credential files, password-manager stores, keyrings, and browser profiles. A path that resolves into either is refused, even through a symlink. The configuration directory is `~/.config/neha` by default. The daemon creates and probes only its own configuration directory; it never creates, labels, or probes a user-sensitive path. A Bot with full access reads both as the machine's user does.

The same split reaches Files: in the shell, `neha file get` writes a File of the Chat into the Bot's own directory, and `neha chat send --file` reads a file there and sends it to the Chat. Both run as shell commands and go through the approval gate like other shell commands. [Send and receive Files](files.md#let-the-bot-take-and-deliver) covers them.

In granted mode on Linux a shell command runs in a sandbox that starts from an empty root. The host's system directories are mounted read-only so programs run, and only the Bot's own directory, its read-write grants, and the run's `--cwd` directory are writable; a read-only grant and the toolchain are mounted read-only. The machine user's home and `/run` are not mounted at all, so a command cannot read `~/.ssh` or another unread place, and the session bus, Docker socket, and user runtime sockets are absent. An empty tmpfs covers the Computer's configuration directory and each user-sensitive store, and `/dev`, `/proc`, and a fresh `/tmp` are the sandbox's own. A private IPC namespace and a fresh session keep the machine's shared memory, message queues, and controlling terminal out of the sandbox. A write outside the writable roots, such as one in that `/tmp`, is gone when the command ends and never reaches the machine's own `/tmp`; every other path in the sandbox is read-only, so a `..` out of the Bot's folder fails instead of landing in a scratch directory. The resolver configuration is the one host file the sandbox binds by itself, and it never mounts the whole of `/run`. This minimal root file system is Linux-only; macOS and Windows use the Seatbelt policy and the restricted token described below.

On macOS the desktop app starts the paired Local Computer. A granted shell uses `/usr/bin/sandbox-exec` with a fresh Seatbelt profile for each command or skill script. The profile denies reads of your home folder, AppleEvent sending, the login keychain, and the shared launchd and X11 sockets; it also denies reading another process's information and signalling processes outside the sandbox. The shell can read the Bot folder, a selected toolchain, and its grants, and can write in the Bot folder, its read-write grants, the run's `--cwd`, and a private `TMPDIR`. The Computer configuration and the user-sensitive places stay denied even inside a grant. File tools check opened descriptors with `F_GETPATH`. Full access runs directly as the machine user. Cancellation and timeout signal the shell's process group. The Mac build is **Experimental** until the real-machine checks below pass.

Keep the Bot folder, grants, and run directory in place while a macOS command runs. Seatbelt grants access by path. If you replace a writable directory at the same path, the running command can write in its replacement.

Apple has deprecated `sandbox-exec`. Before connecting, the daemon checks that the installed version enforces the policy. If that check fails, `neha computer run` reports a fence error and stops. Record `sw_vers` and `uname -rm` when reporting a failure. Check the following on each target Mac with the signed desktop app.

| Check | What to verify |
| --- | --- |
| M-1 | Use a disposable file outside the allowed folders. A granted shell must refuse both overwriting and deleting it. Write in the Bot folder, a grant, and the run directory. Check timeout and cancellation with a long-running child. |
| M-2 | A granted shell must refuse to read a marker in the configuration directory, a marker in your home folder, and a marker in `~/.ssh`. It must be able to read a file under `~/.rustup/toolchains`. The desktop app must still pair and reconnect. |
| M-3 | Use a test environment with `sandbox-exec` unavailable. Starting the daemon must report the fence failure and leave the Computer offline. |
| M-4 | Start the packaged desktop app and check the Local Computer connection. Record the Accessibility and Screen Recording permission status for the signed app. |

On Windows the Local Computer starts each shell under a read-and-write restricted token at Low integrity, so the shell must be PowerShell 7 (`pwsh`): Windows PowerShell 5.1 cannot read its policy registry keys with the restricted token's rights, and a Computer that only has 5.1 fails its startup probe instead of serving without read isolation. Install PowerShell 7 to serve a read-isolated Local Computer. A fenced command starts another program directly or with PowerShell's `Start-Process`, which uses the normal process-creation path; `cmd.exe`'s `start` builtin asks the shell to launch it instead, and the read-restricted token can refuse that launch. The token can read the Bot folder, its grants, a selected toolchain, and the system directories, and it cannot read the rest of your user profile; its `%APPDATA%` and `%LOCALAPPDATA%` point into the Bot folder, so programs that keep settings there still run. The shell can write and delete in the Bot folder, a fresh private temporary directory, and accepted read-write grants and `--cwd` directories. An external directory must have a DACL that permits the fence to isolate its writes. For example, an allow ACE granting Everyone write access prevents the shell from starting. An inheritable ACE reaches only entries created after it is written, so each command also applies the capability ACE and Low label to the entries a write root already holds. That walk shares the folder scan's entry and depth limits (10,000 entries, depth 8); a tree beyond them fails the command closed instead of starting half-fenced, and the toolchain and CLI roots use the same budget and fail the shell closed. A one-off answer's root and existing entries, and the run's `--cwd`, are restored when the command ends; files created inside a one-off root during the command are not part of that restore. A standing write grant keeps the ACE and Low label on its existing entries after the command, and revoking the grant does not remove them from those entries; this is a known Experimental deviation. A standing read-only grant and the toolchain and CLI roots get a read-only ACE on existing entries too; revoking the grant removes it from the grant's root and the entries the fence scanned (10,000 entries, depth 8), while the toolchain roots stay, and a larger tree keeps the ACE because that removal is best-effort. Each read-only grant has its own capability SID, and a newly built token carries only the grants the current list still names, so a restart or an offline revocation cannot leave a token that still reads the folder. An install upgraded from the previous Experimental build can still hold read ACEs written under the Workspace capability SID, which every token carries for the Bot folder. Revoking such a grant on the upgraded build removes both the current grant's ACE and that legacy ACE, but only after at least one Local Action has reached that Computer on the upgraded build while the grant was still current: `neha bot grant` changes only the Space record and sends no frame. With no such Action, only an `icacls` removal clears the ACE. A folder already revoked while the old daemon was offline needs the same grant, one Local Action, and revoke sequence, or an `icacls` removal. The daemon probes that write fence before it serves and fails closed if the token or fence cannot start. A Bot folder containing a hard link, reparse point, or special file is refused until it is cleaned. Grants, full access, and `--cwd` use the same access model as Linux for file tools and the run's working directory.

The Computer's configuration directories and their existing children carry a Medium `NO_READ_UP | NO_WRITE_UP` label as a second layer under the restricted token. The daemon probes a pre-existing marked file, a readable control inside the Bot folder, and a file outside every grant that the token must not read. If Windows refuses the label or the probe can still read a marked or outside file, the daemon fails closed instead of serving a weaker boundary. The daemon recurses only into the write roots it fences and the read-only roots it grants, and only within the bounded scan; it never rewrites the rest of a user directory. This Experimental boundary covers what the shell reads inside your user profile and what it writes; it does not isolate resources a program reaches through profile-public directories or through DPAPI and Credential Manager, which stay readable to the machine user's own programs. Isolating those is part of the AppContainer work that makes Windows a Tier 1 Computer. The Windows build is **Experimental** until the real-machine checks pass. `NEHA_ALLOW_UNSANDBOXED_COMPUTERS` remains only for older Windows binaries that report no fence.

Windows commands prefer PowerShell 7 from its standard installation or a non-`WindowsApps` `PATH` entry, then Windows PowerShell 5.1, then `cmd.exe`. PowerShell output uses UTF-8, and the `cmd.exe` fallback switches to UTF-8 before the command. PowerShell uses a process-scoped execution-policy bypass and does not change the system policy; if Group Policy enforces a stricter policy, a long command or script fails through the normal shell failure path. A native exit code is preserved when the final command is a literal, bare variable, or expandable string that resolves to an Application; scriptblocks and other dynamic forms return 1 on failure. Expandable targets containing `$()` subexpressions are not re-expanded for exit-code detection and also return 1 on failure. A long PowerShell command runs from a private temporary `.ps1` file that is removed when the action ends. The UTF-8 preamble precedes the command, so script-level `using namespace` declarations and top-level `param()` bindings are not available to shell commands; skill scripts keep their own top-level semantics.

Every command starts suspended in a Job Object. Once Windows accepts the Job assignment, a timeout, cancellation, closed channel, or daemon exit ends the command and its descendants. Spawn and assignment are separate API calls, so a daemon exit in the tiny window before assignment can still leave the suspended child; DSH's launcher has the same window. A Windows skill script must be a `.ps1`; other extensions are refused instead of being reparsed by another shell. PowerShell runs a fixed private wrapper with `-File` and no host arguments; the wrapper reads the script path and Base64 argument file from environment variables and invokes the script with splatted arguments, so a trailing `-label:` stays an argument. An explicit script exit code is preserved, while a script that finishes normally returns 0. The wrapper command line is limited to 30,000 UTF-16 units. The script, argument file, and wrapper are removed on success, failure, cancellation, or a dropped action.

In granted mode the daemon checks a Bot's folder before it serves it. A hard link, a symlink or reparse point, or a special file in the folder makes the daemon refuse that folder until it is cleaned; keep links and special files out of the Bot's directory. A Bot with full access is served without that check.

On Linux, a machine whose `bubblewrap` cannot start a sandbox does not serve as a Computer.

## Local screen viewing

A paired Computer can offer its owner a live view of the Linux X11 display, the primary Windows desktop, or the primary macOS display (macOS 14 or later with Screen Recording permission). The desktop app checks both its own pairing and the CLI pairing for the open Space and shows the matched Computer’s viewing status. Watch appears when the daemon advertises viewing. On another device, **Take control** appears when the daemon also advertises verified keyboard and mouse input. The same account must own the Bot and Computer. Older daemons remain read-only. See [Watch a Local Computer](screen.md#watch-a-local-computer) for setup and the scope of the shared picture.

## Local application control

A ready Local Computer lets its owner operate native application windows through the operating system's accessibility tree. The Bot uses refs from a snapshot instead of screen coordinates. Neha and its desktop, driver, and helper processes are not targets. Application control is independent of the Computer's pixel screen capability.

### Install the pinned driver

The daemon runs only the native `agent-desktop` 1.4.0 CLI from the Local Computer's configuration directory:

| Platform | CLI daemon default installation path |
| --- | --- |
| Linux and macOS | `<absolute XDG_CONFIG_HOME>/neha/agent-desktop/1.4.0/`, or `~/.config/neha/agent-desktop/1.4.0/` when `XDG_CONFIG_HOME` is unset or relative |
| Windows | `%LOCALAPPDATA%\Neha\computer\agent-desktop\1.4.0\` |

An absolute `NEHA_COMPUTER_HOME` replaces the CLI daemon's configuration directory. The target is then `$NEHA_COMPUTER_HOME/agent-desktop/1.4.0/`.

The desktop app uses a different directory for the Local Computer it starts. It sets `NEHA_COMPUTER_HOME` to `<Electron userData>/computer`, even when the environment already names another value. For the packaged app named Neha, the usual paths are:

| Platform | Desktop app installation path |
| --- | --- |
| Linux | `$XDG_CONFIG_HOME/Neha/computer/agent-desktop/1.4.0/`, or `~/.config/Neha/computer/agent-desktop/1.4.0/` when `XDG_CONFIG_HOME` is unset or relative |
| macOS | `~/Library/Application Support/Neha/computer/agent-desktop/1.4.0/` |
| Windows | `%APPDATA%\Neha\computer\agent-desktop\1.4.0\` |

The desktop app always runs the bundled Local Computer with its Local Space. It checks the installed files; if the driver is missing or damaged, it installs it in the background. Pairing, shell commands, and file access can start while it downloads. A newly installed driver takes effect when the Local Computer reconnects automatically. In the desktop app’s native **Neha → Settings** menu, you can see the installation status and retry a failed download. An installed driver still needs the operating-system permissions below.

For a CLI daemon on Windows, open PowerShell in this repository and run:

```powershell
.\eng\agent-desktop\install.ps1
```

The script uses `NEHA_COMPUTER_HOME` or the Windows CLI default shown above. On macOS or Linux, set `NEHA_COMPUTER_HOME` to the CLI configuration directory and run:

```bash
eng/agent-desktop/install.sh "${NEHA_COMPUTER_HOME:?set NEHA_COMPUTER_HOME}/agent-desktop/1.4.0"
```

All three installers download the native v1.4.0 tarball from `vercel-labs/agent-desktop`, verify its SHA-256 against [the pinned manifest](../eng/agent-desktop/checksums-v1.4.0.txt), and install the executable with its helper where the platform archive supplies one. The upstream license is Apache-2.0. [Distribution details](../eng/agent-desktop/README.md) record the release and checksum sources.

The installer writes a `SHA256SUMS` receipt beside the native files. On Unix the installation directory and native files have mode `0700`. A missing driver, a checksum mismatch, or an unready backend leaves application control unavailable.

### Permissions and launch path

The owner grants the operating-system permission in the machine's own settings. Windows uses UI Automation, macOS uses Accessibility, and Linux uses AT-SPI2. The Computer reports the driver's actual permission state and offers application tools only when the required permission is granted. An empty relevant permission list does not enable application control.

Windows emits an `accessibility` permission only for a ready, granted UIA backend; otherwise its permission list stays empty. Other platforms report `unknown` when they cannot observe a state. The Computer panel projects `app_control` separately from `screen`, so a Local Computer can offer application tools while `screen` is false.

On macOS, TCC attribution follows the responsible process that macOS identifies. The signed desktop app and a Terminal launch can name different responsible processes. Check the launch path you use, grant the process macOS names, and refresh the Computer's permissions. Neha does not promise that a grant for one process or launch path covers another.

After you grant a newly missing operating-system permission, reconnect the Local Computer. Restart `neha computer run`, or restart the Local Computer from the desktop app, so the daemon probes the driver again and renegotiates `supports_app_control`. Refreshing the permission list alone does not update the greeting capability.

### What the Bot can use

When the driver is ready, the owner's Bot gets six tools:

| Tool | What it does |
| --- | --- |
| `app_windows` | Lists targetable application windows. |
| `app_snapshot` | Reads one window's accessibility tree and returns qualified refs. |
| `app_click` | Clicks a control from the latest snapshot. |
| `app_type` | Types text into a control from the latest snapshot. |
| `app_set_value` | Replaces a control value from the latest snapshot. |
| `app_scroll` | Scrolls a control from the latest snapshot by 1 to 10 units. |

Shortcuts such as Enter and Ctrl+S are unavailable through `app_key`. The pinned driver’s `press` command targets an application or a live window ID. A window ID can change owners between a snapshot check and key delivery. The command cannot bind a key to the verified snapshot ref and process instance, so Neha cannot exclude its own windows on this path. Use a snapshot control such as a Submit button when the app offers one. Only the Local Computer’s owner can use the six tools.

The first application-control action asks for approval with the reason `first_app_control`. Allow covers the rest of that run. Always allow creates Approval rules for the six application tools only, limited to the same Bot, acting User, and Local Computer. Those Approval rules do not authorize shell commands; shell Approvals and Approval rules remain separate.

A ref is valid only for the Bot's latest snapshot generation of the same window process. Taking another snapshot replaces the old refs. If the window closes, restarts, changes process, or no longer matches the snapshot, the action fails as stale. List the windows and take a fresh snapshot before trying again.

### Real-machine checks

No real-machine acceptance is recorded yet. Before you rely on a platform or on background operation, record the OS version, Neha launch path, signing state, driver status, and the result of each check.

Use the following checklist on Windows 10 Home, Windows 11 Home, and macOS 14 or later. Record the app build, display configuration and scale, permissions, and observed result separately for each machine. Mark skipped checks as untested.

1. On Windows, give a Bot a disposable project folder grant and run a shell in a separate disposable `--cwd`. Check that it can create and remove files in both directories and cannot overwrite or delete a sibling file. Remove the grant, run another action with the updated grants, and inspect the folder ACL for removal of the Bot-specific allow ACE.
2. On macOS, run checks M-1 through M-4 in [the write fence guide](#the-local-computers-workspace-and-the-write-fence). Check both the denied and granted Screen Recording and Accessibility states. Reconnect after each change. Verify Watch needs Screen Recording and Take control additionally needs Accessibility.
3. Enable the Local Computer on a clean desktop installation. Check that **Neha → Settings** reports the pinned driver installed. Test Windows without Git Bash. Exercise the six application tools below on a disposable editor and browser, including refusal of Neha's own windows.
4. From another device, open **Watch**, **Take control**, click and type in a disposable window, and choose **I’m done**. Verify the local application menu at each step. The local Computer panel should show status without a picture of itself. Lock the machine during a watch and check that the viewer reports capture unavailable.
5. Open two remote viewers. Take control in one, hold a modifier key, and quit Neha on the machine. Check that the key comes up, both sessions disconnect, and the menu and Space close cleanly. See [screen limits](screen.md#what-the-panel-does-not-do-yet) for cases to record separately.

| Platform | Accessibility backend | Launch-specific check |
| --- | --- | --- |
| Windows | UI Automation | Test the signed desktop app and each proposed Terminal or service launch path. |
| macOS | Accessibility and TCC | Test the signed desktop app and Terminal separately; record the responsible process macOS names for each. |
| Linux | AT-SPI2 | Test the desktop session and any proposed headless or service launch path separately; an untested path is not supported. |

For each platform, verify all of the following:

1. List windows, take a snapshot, and use each of `app_click`, `app_type`, `app_set_value`, and `app_scroll` on a disposable application.
2. Repeat the actions while the target window is unfocused and another application has focus. Record any backend that refuses background input; do not describe that platform as verified for background use.
3. Confirm that Neha, Electron, the driver, and helper windows do not appear as targets and that a direct self-target action is refused.
4. Deny the required operating-system permission. The Computer must refuse application actions. It reports the denial where the platform exposes that state; Windows can keep the permission list empty.
5. Close and restart the target window or process. Refs from the old snapshot must fail as stale.
6. Confirm that a non-owner cannot use the tools and that a Hosted Computer never offers them.
7. Confirm that `app_control` can be true while `screen` is false when the native accessibility backend is ready but no pixel screen is available.
8. Grant a permission after an initial denial, reconnect, and confirm that `supports_app_control` is renegotiated. Confirm that `first_app_control` covers only the six app tools for the same Bot, acting User, and Local Computer.

## Let a Bot use a second Computer

A Bot lives on one Home Computer. You can also let one of your own Bots use another Computer you own, without moving it: the Bot keeps its Home, its Watchers, and its memory, and reaches the second machine only when you ask it to.

List the Computers you own and pick the two ends:

```bash
target/debug/neha computer list
BOT_ID="<the Bot that should reach the other machine>"
LAPTOP_ID="<the Local Computer>"
target/debug/neha computer grant "$LAPTOP_ID" "$BOT_ID"
```

In the app, open the Bot's settings, expand **Advanced settings**, and choose **Computer & permissions**: **Granted computers** lists each machine you let it use, with that machine's kind and status. Under **Add computer**, choose another Local or SSH Computer, then choose **Grant access**; the remove action revokes one.

An SSH Computer has no folders and no full access; its machine decides what it allows. It also offers no Screen and no app control, because the Space reaches it over SSH alone.

Open a machine in **Settings → Personal Computers** to see the Bots that run there and those granted access from another Home. Check a Bot's file access on its row. A machine's system permissions are separate: they do not give every Bot full access. The grant action appears only when another Bot you own can be granted access.

`neha computer ungrant "$LAPTOP_ID" "$BOT_ID"` revokes it, and revoking takes effect at the next action that names that machine. A grant works only when you own both the Bot and the Computer, and only in your own private Chat with that Bot: a Group, a Board Task, an Automation, or a Subagent cannot use it. An exclusive Computer still holds only one Bot, counting the Bot that lives on it and the Bot a grant lets use it; make it shared first or choose another Computer.

Ask the Bot to work on the second machine by naming it:

```bash
target/debug/neha chat send --bot "$BOT_ID" "Read ~/Desktop/Q4.xlsx on my laptop and summarize it here"
```

The Bot sees both Computers in its prompt and can pass `computer` (a name or id) to `shell`, `read_file`, `write_file`, `list_files`, and `run_skill_script`. `list_computers` reports each Computer's connection state, and `transfer_file` copies a file of at most 16 MiB between them. Omitting `computer` runs on the Home Computer, so a prompt that names no machine changes nothing.

The two filesystems stay separate. Reading or writing a path names the Computer it is on, and a Bot never assumes a file from one machine exists on the other.

While a Chat's Bot may use more than its Home Computer, the overview's **Activity** tab shows one button per machine above the **Computer** card. The card follows the machine of the Run's latest action and lets you choose another; the preview and Screen below stay with the Home Computer, while a granted machine shows its details and status. Activity rows and Approval cards name the machine when an action is not on the Home Computer, and a lasting approval says which machine it covers.

`neha computer grant` names a Local or SSH Computer in this version; a Hosted Computer is refused with that explanation. A granted Local Computer that is offline answers with a readable error before the Chat shows an approval card. The grant never blocks a message and is never woken just because a run started.

Each Computer keeps its own approval rules; a Local Computer also keeps its own folder grants and full access. Use `--computer` to change the second machine's access without touching the Home Computer:

```bash
target/debug/neha bot grant "$BOT_ID" ~/Desktop --computer "$LAPTOP_ID"
target/debug/neha bot full-access "$BOT_ID" on --computer "$LAPTOP_ID"
```

`neha bot access "$BOT_ID"` then prints one block per Computer. A Hosted or SSH Computer serves no folder grants, so `--computer` applies only to a Local Computer.

If a run read something outside the granted machine first, such as a web page through an MCP server or a command on the Home Computer, the next command or write on the laptop or SSH host asks once before it runs. That card explains the cross-machine move, offers only Allow once or Deny, and cannot be skipped by Minimal prompts or Auto review; it never becomes a lasting rule. A new message starts a clean run.

## Moving a Bot

Move a Bot between any Computers you own: Local, Hosted, and SSH, in any direction. The target is another Computer, so its id is not the `COMPUTER_ID` you created the Bot with:

```bash
BOT_ID=$(target/debug/neha bot list | awk '$2 == "Runner" {print $1; exit}')
COMPUTER_ID="<the id of the other Computer>"
target/debug/neha bot move "$BOT_ID" --computer "$COMPUTER_ID"
```

An exclusive target accepts one Bot, so a move to it is refused when it already holds another Bot; make it shared first or choose another Computer. If the Bot has granted folders or full access, a move to a Hosted or SSH Computer is refused because neither serves them. The refusal names what to change.

The command prints the Computer the Bot now works on. The Bot's memory, its Chats, and the Files it delivered stay with it.

Files do not move. The old Computer keeps its Workspace, so work the Bot did not deliver stays there. A Local or Hosted Computer gives the Bot a directory of its own inside its Workspace; the first action there creates the directory when it does not exist, and a directory that already exists keeps its files. An SSH Computer creates nothing: every Bot on it works in the login directory or the default remote directory the owner set, so Bots there share the remote tree. A Bot moved to a Local Computer asks for approval on its first action there, and one moved to an SSH Computer asks on every action that runs or writes; a Hosted Computer asks nothing.

A run already under way finishes on the old Computer. A run that starts after the move uses the new Computer, including a request that was still waiting in the queue for a reset or for Local Standing Work.

The old Computer may be offline when you move the Bot. If the new Computer is offline too, the move is still recorded; a purely textual Run still answers, and its Computer tools answer offline until the new machine is back.

## Background processes

A Bot's `process_start` tool can keep a background process alive after its Run ends. `neha computer process` reaches the same background processes from the CLI. The Space applies the privacy rule: only the User who authorized a process and still reads its Conversation sees its label, command, working directory, and terminal. A Computer's owner sees the resource line of another User's process, and Space administration adds no privilege.

List the background processes you may see:

```bash
target/debug/neha computer process list
target/debug/neha computer process list --computer "$COMPUTER_ID" --chat "$CHAT_ID"
target/debug/neha computer process list --chat "$CHAT_ID" --thread "$THREAD_ID"
```

Each line gives the session id, the Computer's and Bot's short ids (their last eight characters), the status, the label or command, the exit code, and what you may do with it. A running process shows `exit -`, and an exited one shows `exit -` when its exit code was not recorded. The last field is `inspect, stop`, `inspect`, `stop`, or `-`. A redacted row shows `[redacted]` in place of the label or command and names no Chat, command, or working directory.

`--computer`, `--chat`, and `--thread` narrow the list, and you may combine them; the Space applies all. A Thread filter needs its Group, so pass `--chat` with `--thread`. `--json` prints the full `ProcessSessionListResult`, including the full Computer and Bot ids, the Chat and Thread, the label, the command, the working directory, whether the process runs a terminal, and whether a silence watch is armed. Use it when a script needs an exact value.

Read one background process's output:

```bash
target/debug/neha computer process show "$COMPUTER_ID" "$SESSION_ID"
target/debug/neha computer process show "$COMPUTER_ID" "$SESSION_ID" --stream
```

`show` prints the logical lines of a terminal screen exactly; soft-wrapped rows are joined, and trailing blank rows are dropped. Without `--screen` or `--stream` it reads the process's shape first: a process that runs a terminal shows its screen, and one that runs over pipes shows its output stream. `--screen` on a process that runs over pipes is refused, and the refusal names `--stream`.

`--stream` prints the raw retained output exactly: the newest stdout bytes, then the newest stderr bytes, up to the newest 16 KiB, so a long run shows its recent output rather than its start. It writes notes about bytes the Computer dropped and the end of the retained output to stderr, so stdout stays clean for a script. `--stream` reads any process, while `--screen` names the screen view explicitly for a process that runs a terminal; the two cannot combine. `--json` prints the full `ProcessSessionSnapshot`, including the stdout cursors, the screen geometry, and whichever view the command read.

Stop a background process:

```bash
target/debug/neha computer process stop "$COMPUTER_ID" "$SESSION_ID"
```

A successful stop prints `Stop requested for <session-id>.`. The User who authorized the process, the Computer's owner, and the Bot's owner after the User's Bot access was withdrawn may stop it. A background process that already exited reports the same success. A caller without that authority gets the Space's refusal, and `neha` exits 2. `neha computer list` prints full Computer ids, and `process list` prints the session ids to pass to `show` and `stop`.

## While the machine is offline

A Local Computer is online while its daemon holds the channel to the Space. A process-local Hosted Computer is always online because it runs in the Space process. A worker-backed Hosted Computer is online only while its worker's channel is up; it may be asleep between runs. If a Computer is offline, `neha computer list` says so. A Message still reaches the Model; a Local Computer tool answers offline, and a worker-backed Hosted Computer wakes on the first Computer tool.

An SSH Computer is Ready before its first connection and after an idle connection closes, Connected while a connection is open, and Unreachable after an attempt fails. Its status names the reason to its owner, while a reader who does not own it sees only that the host could not be reached. An action on an Unreachable SSH Computer fails and names the reason.

A worker-backed Hosted Computer wakes when a Computer tool, Hosted Watcher check, Watch, or Wake needs it, and stops after an idle period with no such demand. A check no user drove leaves a shorter idle window than interactive work; the operator chooses both windows and whether a Computer stays awake, and [Run a Space in containers](container.md#hosted-computers) covers the settings. A Computer Action already in flight when the worker stops is recorded as failed or unknown; a purely textual Run continues, and its next Computer tool wakes the worker again.

On a worker-backed deployment, open a Hosted Computer in **Settings → Personal Computers** to rename, wake, or stop it. Choose a Bot there to open its Chat and Screen. You can delete a Hosted Computer only after its Bots move off, and the Default Computer is never deleted. The Operator sets `NEHA_DESKTOPS_PER_USER` and `NEHA_DESKTOPS_PER_SPACE` as defaults; an Admin may override both quotas in Settings → Space → Space Computers. An Admin also reads every Hosted Computer and can force-stop its Worker from that section. A force stop ends the Runs working on that Computer (they are recorded cancelled) and releases its screens before the Worker stops, so the stop is not undone by their demand; it changes nothing else. [Run a Space in containers](container.md#hosted-computers) covers the settings.

The channel speaks version 18, and a Space accepts versions 17 and 18 during an upgrade. A version 17 daemon still serves Run-bound processes, but a background process, the screen view, a silence watch, and the read-only terminal inspect are refused with an answer that the Computer must be updated; everything else keeps working. A version 16 daemon is refused now that the one-version upgrade window has moved. If the Space refuses an older daemon, update both to the same release and restart `neha computer run`.

A background process survives the Run that started it and the channel it started on. While the daemon holds no channel, the process keeps running and its exit or silence wake waits in the daemon's bounded event buffer. On reconnect the Computer sends a synchronization frame first: metadata and read cursors for every background session it still holds, never their output. The Space then catches up the buffered notices, and a Session the Computer no longer lists is treated as ended. A Restart of the daemon itself ends its background sessions: a new daemon process gets a new identity, so stale session ids can never collide with the old ones.

`neha chat send` waits up to 180 seconds for the run to end. If the run is still queued, the command stops with `the run did not end within 180s`, and the Message and its run stay in the record.

When the daemon starts again with `neha computer run`, it reconnects. A Computer tool never waits for an offline Local machine: it answers offline. Only an already approved Local action or Local Standing Work stays queued and resumes when the machine returns. Read the Chat later for the reply; do not send the same Message again. `neha chat list` names the Chats, and `neha chat read <chat-id>` shows their Messages.

If the connection drops while an action runs, the Space records that action as unknown and fails the run. The Bot tells the Chat that it lost its Computer. The run does not resume.

If the Space itself stops while a run works, the next start continues the run from its record. Completed steps replay into the Model's context; an action that started and never returned is checked, not run again: a `write_file` counts as done only when the file holds exactly the requested content, and any other unfinished action makes the run fail with its result unknown. A step whose Model reply never arrived is called again from its start; that call may be billed twice even though the Space did not keep its usage. A recovered continuation can still fail if its Provider is unavailable. The Bot answers once, and no recorded action runs twice.

A run recorded before the Space recorded the access it starts with continues with granted access only: no full access and no grants. A run whose record names a working directory from before the Space marked one writable does not continue: the Bot asks you to send the message again, and that directory is not made a write root.

The machine ends the command it was running when the channel drops. macOS cleans up the process group and children it has observed. A child that leaves the group and loses its parent before an observation can remain running.

## Troubleshooting

| Symptom | What to do |
| --- | --- |
| `pair` asks for a Space URL | Pass `--space <url>`, or sign in from the CLI so it can ask the Space for a ticket. |
| `pair` stops before printing a Computer | Read the error it prints. A ticket that expired or was used, a workspace directory it cannot create, and a Space it cannot reach are the common causes. |
| `pair` returns 403 for a Space that looks local | The URL is loopback, but the Space is reached through a container proxy, so its local-ticket route refuses the machine. Run `neha computer pair --space <url> --pairing-code` and approve the printed code. |
| `pair` or `computer run` reports an older pairing | The old `~/.neha/computer.json` blocks both commands while it exists. Delete it, or move it into storage the machine's Bots cannot read, then run `neha computer pair`; the new pairing goes in `~/.config/neha/computer.json`. Any copy may still hold a valid credential, so keep it private. |
| `computer run` refuses `--workspace` | The machine is paired with more than one Space, so one directory cannot be the Workspace of all of them. Pass `--space <url>` with `--workspace`, or give each Space its own root. |
| `computer run` reports the pairing belongs to another Space | `NEHA_DESKTOP_SPACE_URL` names an origin the running pairing does not have exactly, or several Spaces are paired without `--space`. Start the Space explicitly with `--space <space_key>`; the desktop must also update the saved `space_url` when a Local Space's port changes. |
| `computer pairings` lists nothing | The machine has no saved pairing. Run `neha computer pair`, or check that `NEHA_COMPUTER_HOME` names the directory the daemon uses. |
| A `computer list` workspace is empty | A Local Computer's workspace is empty when the Space recorded no path for it; a Local Computer paired with `computer pair` records none. `neha computer run` prints the real root. |
| `bot create` or `bot move` refuses an exclusive Computer | The Computer already has a Bot. Make it shared with `neha computer update <computer-id> --shared`, or choose another Computer. |
| `computer update` refuses `--exclusive` | More than one Bot uses the Computer. Move a Bot to another Computer first. |
| `bot move` to a Hosted Computer is refused | The Bot carries granted folders or full access, and a Hosted Computer serves neither. Turn them off, then move the Bot again. |
| An older record uses `real` or `managed` | An old `real` Computer reads as Local and an old `managed` one as Hosted. No action is needed. |
| `pair` or `computer run` reports the workspace is inside the configuration directory | The configuration directory is `~/.config/neha` by default, and a Workspace root inside it is refused. Pair again with `--workspace` outside that directory. |
| `chat send` stops with a run waiting for approval | Answer the card in a terminal, or use `neha approval allow <approval-id>` from the ids it printed. [Approvals](approvals.md) covers it. |
| `chat send` stops with a run waiting for a Question | Send another Message in that Chat or Group to answer it, or use `neha question answer <question-id>`. `neha question skip <question-id>` continues without an answer Message. |
| The ticket is not valid | A ticket lasts one pairing and one Space start. Restart the Space, then run `neha computer pair` again; a signed-in CLI can also ask for a ticket when no ticket file is present. |
| A read reports the path is hidden from this Computer | The path is inside the Computer's configuration directory, which granted mode hides from Bots. A Bot with full access reads it; turn full access off to hide it again. |
| A Bot's folder is refused | The daemon reports `it contains a hard link`, `it contains a symlink`, or `it contains a special file`, or `it is a symlink` or `it is not a directory` when the folder itself is the problem, or the folder exceeds its scan limits (about 10,000 entries and 8 levels deep). Delete those entries from that Space's root under `~/.neha/computer-workspaces/<slug>/<bot-id>` (a version 1 pairing keeps `~/.neha/workspaces/<bot-id>`), or from your `--workspace` folder, then start `computer run` again. |
| The daemon stops after pairing | `bubblewrap` is missing or cannot start a sandbox. Install it and check the sandbox with `bwrap --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind /lib64 /lib64 --dev /dev --proc /proc -- /bin/true`. |
| `bot create` or `computer create` fails because a Hosted Computer cannot start | The Space machine needs a working `bubblewrap`. Install it; for a Bot, pairing this machine and running `neha bot create <name> --computer local` is the alternative. |
| A Bot on a Hosted Computer says it could not start its Computer | `bubblewrap` on the Space machine is missing or broken. Install it and check the sandbox as above; the run fails instead of starting. |
| `computer reset` reports a run in progress | A queued, running, or waiting run blocks the reset. Wait for the run to end, then run `neha computer reset <computer-id>` again. |
| A Computer shows offline | The daemon is not running, or it lost the Space. Start it with `neha computer run` and check its terminal; a reconnect prints a `computer.connect.failed` event on stderr. A daemon that speaks a different channel version is closed the same way: restart it with the matching `neha computer run`. |
| A write is refused | The path is outside the Bot's Workspace, the folders its owner granted, and the run's `--cwd` directory. Write inside those, grant the folder, or answer the approval card that asks for it. Full access removes the fence. |
| Application tools are missing | Install the pinned native driver at the Local Computer's `agent-desktop/1.4.0/` path and grant the required operating-system permission. Reconnect the Local Computer so it renegotiates `supports_app_control`; refreshing permissions alone is not enough. A Hosted Computer does not offer these tools. |
| An application ref is stale | The window or process changed, or a newer snapshot replaced it. Run `app_windows` again and take a fresh `app_snapshot`. |

[Building and verification](building.md#a-computer-sandbox) shows how to install `bubblewrap`.

## Limits

- A Local Computer paired to a Hosted Space can be revoked but not deleted; the Local Space's own machine cannot be unpaired. Re-pairing this machine's recorded default resumes it, while any other record stays offline and a new Computer takes the pairing.
- An SSH Computer can be deleted, and its sealed credential goes with it. The Space refuses Delete while a Bot, a Grant, or a Run still uses it, and a User may own at most 20.
- One machine may serve several Spaces. Each has its own pairing entry, Local Computer, and Workspace root; `neha computer unpair --space <url>` forgets one entry, and one Space's revocation leaves the others serving.
- Moving a Bot does not carry its files: a Local or Hosted Computer keeps a Workspace, and the new one gives the Bot a directory of its own; an SSH Computer creates nothing and uses its login or default remote directory. Saving and restoring a Workspace are not available.
- A Hosted Computer in a Local Space still runs only in the Space process. The containerized Hosted Space runs it in a worker container; a Local Computer never does.
- An SSH Computer has no Screen and no folder fence. A Bot there runs with the remote account's own rights, and a read-only one refuses every action that runs or writes.
- There is no client command to start, stop, or delete a Hosted Computer, and no on-demand stop for a process-local one. A worker-backed Hosted Computer wakes on its first Computer tool and stops from its idle setting; the Supervisor is internal. A provider-backed Hosted machine is not specified yet.
- A worker-backed Hosted Computer has a Screen and a browser of its own, which its User can watch and take control of ([Screen](screen.md)); a process-local one has neither. A Vault entry reaches a Bot's shell and skill scripts on a Hosted Computer, and the file tools receive no Vault value.
- A Hosted Computer runs its sandbox actions without asking unless an Ask rule names one; [Approvals](approvals.md) covers the gate for an action it runs.
- An independent reviewer of approvals is not available.
- A background process's terminal is a read-only snapshot. A Computer's owner can stop another User's process but cannot read its terminal, label, command, or working directory.
- The desktop app enables this computer's fenced Local Computer by default when you start **This computer** and sign in to the Local Space. Startup requires a working [platform write fence](#the-local-computers-workspace-and-the-write-fence).
- Local application control has no completed real-machine acceptance. Background operation and macOS TCC responsible-process behavior must be checked for each supported launch path.

## File access and a run's directory

A Bot on a Local Computer starts in its own directory inside the Computer's Workspace and may write only there. The owner can widen that with `neha bot grant` and `neha bot full-access`:

```sh
BOT_ID=$(neha bot list | awk '$2 == "Runner" {print $1; exit}')
neha bot access "$BOT_ID"
neha bot grant "$BOT_ID" /data/shared
neha bot revoke "$BOT_ID" /data/shared
neha bot full-access "$BOT_ID" on
neha bot full-access "$BOT_ID" off
```

`neha bot grant <bot-id> <path>` adds one extra folder the Bot may read and write; repeat the command for more. A read-only grant is recorded when you answer a Bot's request to read one folder, so the Bot can read and list it without changing it; the two levels are counted separately in **Settings → Computers**. A user-sensitive path such as `~/.ssh` or a browser profile is refused even when you name it, and a folder that contains one of these paths cannot be granted for later runs, run in, or named as `--cwd`: an inherited capability must not reach the store through its parent. A one-time answer may name such a folder for one action; the protected path inside it is still refused. The folder must exist on the Computer that runs the Bot: the client sends the absolute path without checking it, so you can grant a folder from another machine, and the Computer resolves it when it opens the write root. Grant the real folder, not a symlink: the Computer opens a write root without following one. On POSIX, the path is trimmed once where you type it, and a folder name that ends in a space is its own folder: `logs` and `logs ` are different. `neha bot revoke <bot-id> <path>` takes one away, and it also takes away a grant whose folder is gone, matching the path `neha bot access <bot-id>` shows. `neha bot grant <bot-id> <path> --read-only` records only the read-only level, and `neha bot revoke <bot-id> <path> --read-only` removes it without touching a read-write grant for the same folder. A revoke compares the path exactly as you spell it first, so keep a trailing space by quoting the path: `neha bot revoke <bot-id> '/data/logs '` takes the grant for `/data/logs ` and leaves `/data/logs` alone. `neha bot access <bot-id>` shows what is in effect: `full access: on` or `full access: off`, then one `grant` line per folder, or `grants: none`. Only the Bot's owner can change this. Each run fixes its file-tool access when it starts; a change made while a run works applies to the next run, and the current run's file tools keep the access they started with until it ends. The shell mounts the pinned grants that are still current: a grant added while a run works joins the next run, while a revoked folder stops being mounted in the run's next shell command. This is the Bot's file access, not its sharing: `neha bot share` and `neha bot unshare` change who may use the Bot and leave its folders and full access alone.

The Computer's greeting tells the Space whether its paths use POSIX or Windows rules. POSIX paths keep the trimming and component-name behavior above. Windows paths must name a drive-letter absolute folder, such as `C:\Work\Repo`; `/` folds to `\`, repeated separators fold away, and the drive letter becomes uppercase. Windows refuses UNC and device paths, `C:foo`, `..`, NUL, and any component ending in a space or dot. Windows grant comparisons ignore ASCII case, so `c:\work\repo` and `C:\Work\Repo` name one grant. A drive root such as `C:\` is not a granted folder.

A Bot cannot move to a Computer with a different path style while it carries grants. Revoke the grants first, move the Bot, then add grants in the new Computer's path style.

`neha bot full-access <bot-id> on` gives the Bot the daemon process's own file rights and starts no sandbox for it, so the Bot writes and deletes what the machine's user can and its shell sees the machine's own temporary directories and process view. The risk it prints names what that reaches: the Bot can read the Computer's configuration directory, `~/.config/neha` by default, which holds the saved pairing, the machine's token, and the CLI's session credential. Turn full access on only when the Bot needs that range; `off` restores the fence. `on` asks for confirmation at a terminal and needs `--yes` without one; `off` asks for nothing.

A record that turned full access on before the owner's answer was versioned replays as granted, so a Space updated from an older build shows the Bot as granted. The owner turns it on again with `neha bot full-access <bot-id> on --yes`, which records the new answer.

In granted mode a `write_file` action that would write outside the Bot's own directory, the granted folders, and the run's `--cwd` directory makes the run wait for the owner's approval instead of running the action; the Space asks only when it can locate the target path. Allow runs that action once; Always allow grants the folder for later runs. Deny rejects that action and the run continues. A shell that writes outside the fence is refused rather than turned into a request, because the Space does not know the Local Computer's Workspace path. A shell mounted into a grant or into the run's `--cwd` directory is not writable when that folder contains a hard link, symlink or reparse point, or special file, so it cannot change a file outside it. The approval gate still applies with full access: the first use of the Computer asks, and an Ask rule still asks, but full access raises no folder card.

A run can start its actions in another directory with `neha chat send --cwd`:

```sh
neha chat send --bot "$BOT_ID" --cwd /data/project "review the notes here"
```

On a Local Computer, `--cwd` names the directory the run starts in; without it the run starts in the Bot's own directory inside the Computer's Workspace. A Hosted Computer starts in the Bot's own directory and refuses `--cwd`; its shell can reach the rest of the Computer's Workspace. The directory must be absolute, must already exist, and must be a folder. On POSIX, a directory whose name ends in a space is typed with a trailing `/.`, which folds away and keeps the space: `--cwd '/data/logs /.'` records `/data/logs `. A POSIX path that ends in the space itself is trimmed and names the folder next to it. Windows uses the drive-letter rules above and rejects a component that ends in a space or dot.

The directory is that run's file-tool write root and grants nothing to a later run. The shell may also write there when the directory passes its fence checks. The directory is recorded with the run and appears on an approval card. In granted mode the Computer refuses a run whose directory sits inside a hidden root, holds one, or contains a user-sensitive path. The shell mounts an outside write root as writable only when its tree holds no link or special file and stays inside the scan limits; the file tools check every write path. In granted mode a read outside the Bot's directory, its grants, the toolchain, and the system runtime makes the run wait for your answer: Allow reads once, Always allow records a read-only grant for that folder, and Deny rejects that action. A read of a hidden or user-sensitive path is refused without a card. With full access, reads follow the machine user's rights.

## Use an installed coding-agent CLI

An installed coding agent is ordinary software on the Computer, like `git` or a compiler. To let a Bot drive the coding CLI you already use on a Local Computer (or a dedicated dev machine), enable **Full access** for that Bot:

```sh
neha bot full-access "$BOT_ID" on
```

With full access enabled, the Bot's shell and managed processes run in the machine user's normal terminal environment (with Neha's own daemon variables stripped). That means an installed `codex`, `claude`, `pi`, or `grok` CLI, `git`, toolchains, Keychain or file credentials, and proxy settings work just as they do when you open a terminal yourself. The Bot runs the CLI in its shell or through the `process_*` tools, the same way you would. When the CLI is not installed, the Bot installs it as a person would, or asks you to install it and sign in.

You can also toggle **Full access** from the Bot's settings under **Advanced settings → Computer & permissions**, and turn it off at any time with `neha bot full-access "$BOT_ID" off` to restore the sandbox fence.
