# CLI

The `neha` CLI is the terminal and automation surface for Space and Deployment capabilities. [design.md](design.md) states transport, credential, and run-token boundaries.

## Authority

Owned by cli. Routes user and agent operations to owning capabilities; no topic depends on the CLI for domain rules.

## Laws

1. Whatever a User can do in the GUI, a User or an agent can do from the CLI.
2. A Bot's Computer-side shell uses the CLI under a scoped Run token for Files and Pages, while its built-in loop runs in-process inside the Space.
3. The GUI, the CLI, and a Bot all speak to one Space and see the same Record.

## Credentials and targeting

- **Credentials & selection**: Sign-in stores one `HostCredential` authenticating both planes without browser handoffs; `whoami` queries live roles. Login selects a sole Space, keeps a valid one, or prompts; per-command overrides MUST NOT alter saved state, and a saved root prevents localhost fallback.
- **Passwordless & logout**: Disabled password login MUST NOT prompt, exits nonzero, and points to device-code sign-in. Logout and identity commands need no Space; unlinking the last method fails naming fallbacks.
- **Secret input security**: The CLI MUST NOT accept Session tokens, passwords, Provider keys, Vault secrets, MCP tokens, or SSH secrets as arguments, nor print them. Secrets arrive only via hidden prompts, stdin/files, or env vars (explicit options win).
- **Omitted aliases**: Legacy Space identity aliases (`space invite|members|member|accept|register|logout`) are omitted.

## A Bot's shell

A Bot shell receives a Run token, Space URL, and Chat target instead of a User sign-in, permitting ONLY:

- `neha file get <id>` — copy a Conversation File into Workspace.
- `neha chat send --file <path>` — send a File into the Conversation as the Bot.
- `neha page save` — author or append a Page version for the Acting User.

Subagent Run tokens permit `neha file get <id>` alone and MUST NOT send Messages or save Pages; all other commands fail.

## Identifier resolution and defaults

- **Resolution**: Member commands resolve display name first then id (refusing collisions with another User's id); Grant and Model commands resolve valid id first then unique name.
- **Defaults**: Conversation target flags are mutually exclusive; omitting target picks Primary Bot's Chat, else the sole Chat, refusing if several exist.

## Terminal, scripting, and exit semantics

- **Confirmations & departure**: High-risk mutations confirm at a TTY and need explicit flags when piped. Member removal and Space leave print impact counts; `503 cleanup_pending` succeeds and drops the saved Space.
- **Device & SSH trust**: Device-code sign-in prints fixed-prefix code/URL lines (TTY countdown only) and saves after verification. SSH probe, add, and host/port edits require host-fingerprint confirmation (non-TTY fails without one).
- **Runs & waits**: Sends follow Runs by default (staying attached through Screen waits even non-TTY) honoring Sending preference unless overridden. TTY handles Approval, hidden Credential, and Question prompts; non-TTY prints ids and exits, and User-stopped Runs exit `0`.
- **Output & exit codes**: `--json` prints structured responses where supported; terminal output escapes line breaks and control characters in summaries, titles, and errors. Computer wake/stop exit `2` on Space refusal and `1` on other errors; failed probes, tests, scans, missing steps, and migration mismatches exit nonzero.

## Command groups

`neha --help` and `neha <group> --help` own subcommands, flags, and env vars; domain rules live in [specs/AGENTS.md](../AGENTS.md#topic-index).

### Chat

Owned by [Messaging](../messaging/product.md) and [Group](../messaging/group/product.md). Working-directory overrides apply only to existing absolute paths on Local/SSH Computers (Hosted and Groups refuse); Thread lists print newest-first, Threads read oldest-first, and Canvas guards revisions.

### Pages

Owned by [Library](../library/product.md). Only a Bot's Run token writes Pages via `neha page save`; User credentials inspect, list, rename, share, and delete them.

### Vault

Owned by [Vault](../vault/product.md). Secret input follows the non-argument rule (file-path prompts for `multiline`); secret-free schemas need none. Listings mark unreadable entries `needs attention`; replacement repairs them and directs public-only entries to edit.

### Running and operating a Deployment

- **Serving**: Refuses flat legacy homes and ignores retired master-key vars; Local exposes external origins beside loopback while Hosted serves public origin alone. Cluster Space roles MUST configure Workers or disable them ([Space](../space/design.md), [Cluster](../space/cluster/design.md)).
- **Backup, verify & restore**: Run stopped, refusing held locks, symlinks, missing host DBs, or newer schemas (backup refuses non-empty or inside-source targets). Restore checks SHA-256 digests, needs empty target or force, and strips Sessions, invitations, handoffs, Operator/Worker tokens, email codes, and Local pairings.
- **Offline recovery**: Password and Authenticator recovery open stopped host DBs without creating/migrating them and atomically clear Sessions and handoffs. PostgreSQL recovery requires restarting or closing live WebSockets first.

#### Database migration

Expand-and-contract runs under the PostgreSQL advisory lock via the schema-owner connection. Offline SQLite migration needs a stopped hierarchical home with no locks and checks sorted SHA-256 checksums and row counts, exiting nonzero on mismatch ([Cluster design](../space/cluster/design.md#offline-database-migration)).

## Gaps

- `neha run show --raw` reads internal Actions and does not print Record operations, Steers, Compactions, or the raw Event sequence.
- `neha vault set` saves no one-off entry; `neha vault submit --ephemeral` saves one in answer to a request.
- `neha vault list` filters by no template, Bot, or readable state.
- Standalone Board CLI commands (`board grant|archive|restore|canvas --doc|outputs`, solo/shared `board create`, `task create <board>`) remain unimplemented; `neha group board set` attaches Boards to Groups.
- Board flags on other commands (`page share --board`, `bot memory add --board`, and `--board` on `run list`, `subagent list`, `thread list|open`, `search`, and `question list`) remain unimplemented.
