# Computers

A Computer is the machine a Bot acts on. Neha has three kinds: Hosted, Local,
and SSH. Pick one for the access the work needs.

## Compare the three kinds

**Hosted Computer**: runs on the Space's machine (Space process or Worker) with
no pairing. Its shell has the `neha` CLI, Vault values reach shell and skill
scripts, user-space tools under `$HOME` (`$HOME/.local/bin`, `$HOME/.cargo/bin`,
`npm install -g`) join `PATH`, and background terminals work. It cannot read the
User's files or install system packages (read-only system dirs). A worker-backed
one has a Screen and browser; a process-local one has neither. Pick it for
general work, repos, web tasks, or isolated coding runs.

**Local Computer**: a machine the User controls (laptop, desktop, or dev server)
that dials out to the Space with no inbound port. After owner consent, commands
and file tools run natively as that user with no host sandbox, so installed
coding agents (`dsh`, `pi`, `claude`, `codex`, `agy`, `opencode`) and local
toolchains work. Set its policy in **Settings → Computers** (`Run directly`,
`Ask once`, `Ask every time`; defaults to `Ask once`). Background terminals work
on a Home Local Computer (Run-bound in a Subagent) and on an eligible Granted
Local Computer in the owner's solo private chat. Pick it when work needs that
machine's files, tools, or screen.

**SSH Computer**: a host the Space signs in to over SSH to work in the remote
account's files and tools. It has no `neha` CLI, no Vault shell injection,
no background terminal, no Screen, and no folder grants. Writable SSH defaults to
`Ask every time` (or `Run directly`); read-only refuses execution and writes
while allowing reads. Pick it for an SSH-reachable remote server without a daemon.

## Check the Space first

As the acting User's Primary Bot, call `space_info` and `space_list_computers`
before advising or setting up a Computer (load them with `load_tools` from the
`neha` group if needed). `space_info` returns the Space `name`, authoritative
`origin`, and `computers` availability (`hosted`, `local`, and `ssh` with
`available`, `public_hosts_only`, `refusal_reason`). Always use the returned
`origin` in `neha computer pair --space <origin>`; never guess from the browser
URL. `space_list_computers` lists the User's Computers and online state.

If `ssh.available` is false, explain `refusal_reason`: HTTP-proxy egress
deployments cannot use SSH Computers, and private-endpoint refusal blocks private
SSH hosts (use a Local Computer instead). If `ssh.public_hosts_only` is true,
name a public or Operator-allowlisted host. Policy refusals happen before any card.

## Local Computer: adding your own machine

For a personal Mac or Windows computer, the fastest path needs no terminal: call
`present_action` with `target: { kind: "settings", section: "computers", add: true }`
and a short label (such as `"Add your own computer"`). In Neha Desktop, clicking
it adds this computer in one confirmation; in a browser, it guides the User to
download or open Neha Desktop directly on that screen. Adding a Local Computer
automatically grants the owner's Primary Bot access under `Ask once`, so the
Primary Bot can use it right away.

### Reverse pairing (Linux, headless servers, or CLI)

1. Run `neha computer pair --space <origin>` on the target machine (local
   unproxied Spaces may omit `--space`; remote origins must be public `https://`).
2. It prints an eight-character Pairing code (`XXXX-XXXX`) and waits; keep
   `neha computer run` running (Neha Desktop starts it for a Local Space).
3. Claim the code in **Settings → Computers → Add your own computer → Pair via
   command line**, via `neha computer add <code>`, or by pasting it to you. As
   Primary Bot, call `space_add_computer(code, name?)`; the User approves a card
   with the code and optional name to claim and rename it (dash optional, expires
   in 15 minutes).
4. Once listed in `space_list_computers`, a Primary Bot can create a Bot on it
   with `space_create_bot` (`computer` takes a Computer id, `local`, or `hosted`);
   CLI users can run `neha bot create <name> --computer <id>` or
   `neha bot move <bot> --computer <id>`.

## SSH Computer

As Primary Bot, check `space_info` and proceed only when `ssh.available` is true:

1. Call `request_credential(template="ssh", ephemeral_only=true)` to open a
   one-off secure form; it returns an entry name (`once-xxxx`) plus public host,
   port, and username. Never ask for keys or passwords in Chat or pass secrets in
   arguments.
2. Call `space_add_ssh_computer(name, credential, host?, port?, username?,
   workspace?, sharing?, read_only?)`. Omit host/port/username to use the entry's
   values (explicit values must match). The Bot probes the host key without a
   credential so the approval card pins the real fingerprint, then authenticates
   with the sealed credential and stores it in Space SSH storage.
3. One-off entries are destroyed after creation and at Run end; a saved Vault
   `ssh` entry shared with the Bot also works and is preserved.

From **Settings → Computers → Add your own computer → Connect over SSH** or CLI:
`neha computer ssh probe <user@host>` prints the SHA-256 fingerprint,
`neha computer ssh add` records it after confirmation,
`neha computer ssh update <computer> --read-only on`, and
`neha computer delete <computer>`. SSH Computers are shared by default
(`--exclusive` limits to one Bot).

For a dev server, check `space_info` first: use SSH when reachable; otherwise
pair as a Local Computer and run `neha computer service install` (`--system` with
sudo for a system unit, plus status/restart/uninstall) under systemd, or use Neha
Desktop or foreground `neha computer run` on macOS/Windows.
