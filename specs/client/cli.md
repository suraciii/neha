# CLI

## Why

Neha is agent-native: anything a User can do in the browser, a User, script, or coding agent can do from the terminal. The same `neha` binary also runs Local and Hosted Spaces, pairs Local Computers, operates offline backup/recovery, and gives a Bot's Computer shell scoped access to Files and Pages.

## Why this way

- **Single binary, one Record**: Hosting, pairing, maintenance, User workflows, and Bot shell tools live in one `neha` binary. It speaks the same Command surface and Record as the GUI without duplicating domain rules.
- **Non-argument secret hygiene**: Secret flags leak into shell history and process tables. Every command reads secrets solely via hidden prompts, stdin, files, or environment variables (enforced by CLI tests).
- **Strictly scoped Bot shell**: Inside a Bot's Computer shell, a Run token MAY read Board, Task, Thread, Page, and File context read-only. Beyond that it exposes only Conversation File transfer and Page authoring—never User sessions, Space administration, or arbitrary Space commands.
- **Offline operator recovery**: Deployment backup, manifest verification, restore, and locked-out password/Authenticator resets operate directly on a stopped deployment home so Operators never lose ownership of their data.

## Principles

- **Full GUI parity**: Every User capability exposed in the browser has an equivalent, scriptable CLI command; `--help` is the authoritative flag catalog.
- **Explicit targeting without side effects**: Per-command Space targeting overrides never mutate saved credentials or active-Space selection.
- **Passwordless and device-code friendly**: Remote terminals sign in via device-code approval without requiring passwords or browser redirects on the terminal machine.
- **Safe restore by default**: Restoring a deployment backup verifies every file hash and invalidates copied credentials so restored clones cannot impersonate live Sessions or paired Computers.
- **Full background-process parity**: the browser's list, inspect, and stop each have a scriptable command with the same privacy-filtered fields, and [Computer](../computer/README.md) alone defines visibility and stop authority. A machine-readable form keeps automation stable.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
