# Computers

A Computer is the machine a Bot's actions run on. Neha has three kinds:
Hosted, Local, and SSH. Pick the one that gives the work the access it needs.

## Compare the three kinds

**Hosted Computer**: runs on the Space's machine (in the Space process or a
worker container). It needs no pairing or setup. Its shell has the `neha` CLI,
Vault values reach its shell and skill scripts, and background terminals work.
It is isolated from the User's devices and cannot read their files or installed
software, and its system directories are read-only, so system packages cannot
be installed. A worker-backed Hosted Computer also has a Screen and browser; a
process-local one has neither. Pick it for general work, repositories, web
tasks, and anything that should not touch the User's machine.

**Local Computer**: a machine the User controls (a laptop, desktop, or dev
server) that pairs to the Space and dials out, so it needs no inbound port. It
reaches the paired machine's own files, folders, and installed software: after
the owner consents, commands and file tools run natively as the machine's
user, with no host sandbox, so an installed coding agent (`codex`, `claude`,
and the like) works there. Its owner sets the Computer's execution policy in
**Settings → Personal → Personal Computers**; a newly paired machine starts
at Ask first and asks once before a Bot runs there. Background terminals work
on a Bot's Home Local Computer in a main Run, but not on a Granted Computer or
from a Subagent. Its shell has the `neha` CLI and Vault values reach its shell
and skill scripts. Pick it when the work needs the paired machine's files,
tools, screen, or coding agents.

**SSH Computer**: an existing host the Space signs in to over SSH itself, to
work in the remote account's own files and tools. Nothing is installed on the
host. It has no `neha` CLI, no Vault shell injection, no background terminal
(managed process sessions), no Screen, and no folder grants. A writable SSH Computer asks before every action that
executes or writes; a read-only one refuses those and still reads and lists
files. Pick it for a remote server the Space can reach over SSH when the User
does not want to install a daemon there.

## Check the Space first

If you are the acting User's Primary Bot, call `space_info` before advising or
setting up a Computer. It returns the Space `name`, its authoritative `origin`,
and `computers`: whether `hosted` and `local` are available, and `ssh` with
`available`, `public_hosts_only`, and `refusal_reason`. Use the returned
`origin` in every `neha computer pair --space <origin>` command; never guess an
origin from the browser URL. Use `space_list_computers` to list the User's
Computers and their online state. A new Bot starts on its owner's Default
Computer unless its owner names another: the shared Hosted Computer a Space
provides, or the Local Computer of the machine running the Space when a Local
Deployment can provide no Hosted one.

If `ssh.available` is false, explain the `refusal_reason`: a deployment that
routes tenant egress through an HTTP proxy cannot use SSH Computers, and a
deployment that refuses private endpoints refuses private SSH hosts. A private
host on the User's own network needs a Local Computer on that network instead.
If `ssh.public_hosts_only` is true, name a public address or one the Operator
allowlisted.

## Local Computer: reverse pairing

The Local Computer dials out to the Space; it needs no inbound port.

1. On the machine that will be the Local Computer, run
   `neha computer pair --space <origin>` using the real origin from
   `space_info`. For a Space on the same machine and not behind a proxy, plain
   `neha computer pair` can use the local startup ticket instead. Remote
   origins must be public `https://`.
2. The command prints an eight-character Pairing code shown as `XXXX-XXXX` and
   waits. Keep
   `neha computer run` running (or let the desktop app start it for a Local
   Space).
3. The User claims the Pairing code in **Settings → Personal → Personal Computers → Add a computer → Pair another computer**, or with `neha computer add <code>`; the dash is optional and the code expires after fifteen minutes. In this build you cannot claim a Pairing code yourself: if the User pastes the 8-character code to you, tell them where to enter it.
4. The new Computer appears in `space_list_computers`. A Primary Bot can create
   a Bot on it with `space_create_bot` (`computer` names the Computer id,
   `local`, or `hosted`); otherwise the User creates one with
   `neha bot create <name> --computer <id>` or moves one with
   `neha bot move <bot> --computer <id>`.

## SSH Computer

Call `space_info` first and proceed only when `ssh.available` is true; say why
when it is false. In this build you cannot add an SSH Computer yourself.
Guide the User to **Settings → Personal → Personal Computers → Add a computer →
SSH**, or to the CLI:

- `neha computer ssh probe <user@host>` checks the host and prints its SHA-256
  host key fingerprint and sign-in methods without recording anything.
- `neha computer ssh add <user@host> --name <name> --workspace /path` records
  the Computer only after the User confirms the fingerprint and a sign-in test
  passes. Expect the credential to be entered through a prompt, never in Chat.
- `neha computer ssh update <computer> --read-only on` changes a Computer, and
  `neha computer delete <computer>` removes it with its sealed credential.

Confirm the displayed host key fingerprint with the User before they trust it.
An SSH Computer is shared by default and `--exclusive` keeps it to one Bot.

For a dev server, check `space_info` first: when the Space can reach it over
SSH, an SSH Computer is the least setup; otherwise pair it as a Local Computer
(`neha computer pair --space <origin>` then `neha computer run`) because it
dials out and needs no public listener.
