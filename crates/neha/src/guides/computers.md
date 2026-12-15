# Computers

A Computer is the machine a Bot's actions run on. Neha has three kinds:
Hosted, Local, and SSH. Pick the one that gives the work the access it needs.

## Compare the three kinds

**Hosted Computer**: runs on the Space's machine (in the Space process or a
worker container) and needs no pairing. Its shell has the `neha` CLI, Vault
values reach its shell and skill scripts, and background terminals work. It
cannot read the User's files or installed software, or install system packages
(read-only system directories). A worker-backed one has a Screen and
browser; a process-local one has neither. Pick it for general work,
repositories, web tasks, and anything that must not touch the User's machine.

**Local Computer**: a machine the User controls (a laptop, desktop, or dev
server) that dials out to the Space, needing no inbound port. After the
owner consents, commands and file tools run natively as the machine's user,
with no host sandbox, so installed coding agents (`codex`, `claude`, and the
like) work there. Its owner sets the execution policy in **Settings →
Personal → Personal Computers**; a newly paired machine starts at Ask first
and asks once before a Bot runs there. Background terminals work on a Bot's
Home Local Computer in a main Run, but not on a Granted Computer or from a
Subagent. Pick it when the work needs that machine's files, tools, screen, or
coding agents.

**SSH Computer**: an existing host the Space signs in to over SSH, to work in
the remote account's files and tools. It has no `neha` CLI, no Vault shell
injection, no background terminal (managed process sessions), no Screen, and
no folder grants. A writable SSH Computer asks before every action that
executes or writes; a read-only one refuses those and still reads and lists
files. Pick it for a remote server the Space can reach over SSH without
installing a daemon.

## Check the Space first

If you are the acting User's Primary Bot, call `space_info` and
`space_list_computers` before advising or setting up a Computer; if they are
not in your tool list, load them with `load_tools` from the `neha` group.
`space_info` returns the Space `name`, its authoritative `origin`, and
`computers`: whether `hosted` and `local` are available, and `ssh` with
`available`, `public_hosts_only`, and `refusal_reason`. Use the returned
`origin` in every `neha computer pair --space <origin>` command; never guess
an origin from the browser URL. `space_list_computers` lists the User's
Computers and their online state.

If `ssh.available` is false, explain the `refusal_reason`: an HTTP-proxy egress
deployment cannot use SSH Computers, and a deployment refusing private
endpoints refuses private SSH hosts. A private host on the User's network
needs a Local Computer there instead. If `ssh.public_hosts_only` is true, name
a public address or one the Operator allowlisted. Policy refusals happen
before any card is shown.

## Local Computer: reverse pairing

1. On the machine that will be the Local Computer, run
   `neha computer pair --space <origin>` with the origin from `space_info`. A
   local, unproxied Space may omit `--space`; remote origins must be public
   `https://`.
2. The command prints an eight-character Pairing code shown as `XXXX-XXXX` and
   waits; keep `neha computer run` running (the desktop app starts it for a
   Local Space).
3. The User claims the code in **Settings → Personal → Personal Computers →
   Add a computer → Pair another computer**, with `neha computer add <code>`,
   or by pasting it to you. As Primary Bot, call
   `space_add_computer(code, name?)` with the code and an optional name; the
   User approves a card showing the pairing code and optional name, then the
   Computer is claimed and renamed. The dash is optional; the code expires
   after fifteen minutes.
4. The new Computer appears in `space_list_computers`. A Primary Bot can create
   a Bot on it with `space_create_bot` (`computer` names the Computer id,
   `local`, or `hosted`); otherwise the User runs
   `neha bot create <name> --computer <id>` or
   `neha bot move <bot> --computer <id>`.

## SSH Computer

Call `space_info` first and proceed only when `ssh.available` is true; say why
when it is false. As Primary Bot, add one in Chat:

1. Call `request_credential(template="ssh", ephemeral_only=true)` to open a
   one-off secure form. When the User submits it, you get an entry name like
   `once-xxxx` and its public host, port, and username. Never ask for a private
   key or password in Chat, or put secret material in arguments.
2. Call `space_add_ssh_computer(name, credential, host?, port?, username?,
   workspace?, sharing?, read_only?)`. Omit host, port, or username to use the
   entry's values; explicit values must match it. The Bot probes the host key
   without a credential before the card; the card shows the target and the
   real host-key fingerprint that approval pins. After approval, the Bot
   authenticates with the sealed credential and creates the Computer. The
   credential stays sealed in Space SSH storage.
3. A one-off entry is destroyed after successful creation and at Run end. A
   saved Vault `ssh` entry shared with the Bot also works and is preserved.

In **Settings → Personal → Personal Computers → Add a computer → SSH**, or
from the CLI, `neha computer ssh probe <user@host>` prints a host's
SHA-256 fingerprint, `neha computer ssh add` to record the Computer after the
User confirms the fingerprint and sign-in works,
`neha computer ssh update <computer> --read-only on`, and
`neha computer delete <computer>`. An SSH Computer is shared by default and
`--exclusive` keeps it to one Bot.

For a dev server, check `space_info` first: when the Space can reach it over
SSH, an SSH Computer is the least setup; otherwise pair it as a Local Computer
(`neha computer pair --space <origin>`), then `neha computer service install`
keeps `neha computer run` alive under systemd. Use its status, restart, and
uninstall subcommands; add `--system` with sudo for a system unit, or use the
desktop app or foreground `neha computer run` on macOS/Windows.
