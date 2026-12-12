# CLI

The `neha` CLI is the terminal and automation surface for every Space and Deployment capability. [design.md](design.md) states its transport, credential, and run-token boundaries.

## Authority

Owned by cli. Routes every user and agent operation to its owning capability; no topic depends on the CLI for domain rules.

## Laws

1. Whatever a User can do in the GUI, a User or an agent can do from the CLI.
2. A Bot's Computer-side shell uses the CLI under a scoped Run token for Files and Pages, while its built-in loop runs in-process inside the Space.
3. The GUI, the CLI, and a Bot all speak to one Space and see the same Record.

## Credentials and targeting

- **Credential storage**: Sign-in saves one versioned `HostCredential` (root URL, Host Session token, Account, reachable Spaces, selected Space id) with no standalone-Space credential. Legacy Hosted credentials decode into this shape; retired Local credentials ask for a fresh sign-in.
- **Single-token auth**: The Host Session token authenticates Control Plane and every reachable Space in `SingleOrigin` and `Subdomain` Deployments without browser `/__auth` handoffs. `neha whoami` queries live Account and Space roles rather than cached sign-in roles.
- **Space selection**: `neha login` auto-selects a sole active Space, keeps a valid selection, or prompts when several exist. `neha space use <address-or-url>` updates selection without re-authenticating; `--target` or `NEHA_TARGET` overrides one command without altering saved state, and `--url` or saved root prevents assuming localhost.
- **Logout & diagnostics**: `neha logout` needs no selected Space and removes `HostCredential` (`--all` ends every Host Session). CLI Sessions report machine and terminal/process name; unreachable selected Spaces name the Space, Account, and how to list and reselect.
- **Passwordless & external identities**: When `/api/host/config` turns `password_login` off, `neha login` MUST NOT prompt, exits nonzero, and names `neha login --device-code --url ROOT`. `neha account identities list [--json] | unlink <id> [--yes]` needs no selected Space and refuses `last_sign_in_method` naming allowed fallbacks.
- **Secret hygiene**: The CLI MUST NOT accept Host Session tokens, passwords, Provider keys, Vault secrets, MCP tokens, or SSH keys/passphrases/passwords as CLI arguments, nor print them. Secrets arrive only via hidden prompts, `--password-stdin`, files (`--secret-file`, `--key-file`, `--password-file`), or env vars (`NEHA_PROVIDER_KEY`, `NEHA_VAULT_VALUE`, `NEHA_MCP_TOKEN`, `NEHA_SSH_KEY_FILE`, `NEHA_SSH_PASSPHRASE`, `NEHA_SSH_PASSWORD`, with options winning).
- **Omitted commands**: The CLI offers no command or alias for `neha space invite`, `neha space members`, `neha space member`, `neha space accept`, `neha space register`, or `neha space logout`.

## A Bot's shell

A Bot Run's shell receives `NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, and `NEHA_CHAT` instead of a User sign-in. With that Run token, the CLI permits ONLY:

- `neha file get <id>` to copy a Conversation File into the Workspace.
- `neha chat send --file <path>` to send a File into the Conversation as the Bot.
- `neha page save --file <path> --title <title>` (or `--page <id>` to append a version) to author or update a Page for the Acting User.

A Subagent's Run token permits `neha file get <id>` alone and MUST NOT send Messages or save Pages. All other commands are refused under a Run token.

## Identifier resolution and defaults

- **`<user>`** (`user role|transfer|remove`, `quota member`): Resolves display name first, falling back to identifier lookup if unmatched. Refuses and asks for `--id` if the value also matches another listed User's identifier.
- **`--user`** (`bot share|unshare`, Group and Board grants): Resolves listed identifier first, then unique display name. Refuses ambiguous names with candidate identifiers.
- **`<name-or-id>`** (Model commands): Resolves valid identifier first, then exact unique Model name. Refuses ambiguous names with candidate identifiers.
- **Default Chat & `<bot>`**: `--chat`, `--bot`, `--group`, and `--board` are mutually exclusive where offered; `<bot>` in Channel commands resolves name then usable id. Omitting target on `chat read|send|files` and `subagent list` picks Primary Bot's Chat (creating on `chat send --bot`), else the sole Chat, refusing if several exist.

## Terminal and scripting behavior

- **Confirmations & previews**: High-risk commands (`bot full-access on`, `bot delete`, `user remove`, `space leave`, `space delete --name`, `account identities unlink`, `channel disconnect`) confirm at a TTY (`--yes` or `--name` non-TTY). `user remove` and `space leave` print aggregate impact counts (continuing if preview fails); `503 cleanup_pending` succeeds with a notice and drops the saved Space.
- **Device-code sign-in**: `neha login --device-code` prints code and `/device?code=<code>` with fixed prefixes (minute countdown on TTY, silent piped). Decline leaves saved credentials untouched, and `HostCredential` saves only after an authenticated check succeeds.
- **Browser connect**: `neha connect-qr [--watch]` prints `/connect` QR and text (refusing without external or public origin and naming `neha serve --domain <host>`), with `--watch` prompting `[y/N]`. `neha device approve <code>` approves both terminal and phone requests.
- **SSH host key trust**: `neha computer ssh probe` (with credential) and `add` require `--fingerprint` or interactive `[y/N]` trust confirmation; non-TTY fails naming `--fingerprint`. Host or port updates require `--fingerprint`.
- **Following Runs**: `neha chat send` follows target Runs by default (staying attached through Screen waits even non-TTY) and prints replies; `--no-wait` prints targets and exits. Sends follow the recorded Sending preference (`--steer` and `--queue` override per send).
- **Interactive & scripted waits**: TTY prompts for Approvals (Allow, eligible Chat Always allow, Deny, leave waiting), hides Credential input, and prints Question hints. Non-TTY prints Run and request IDs and exits while Runs continue; User-stopped Runs print `The run was stopped before it finished.` and exit 0.
- **Output & exit codes**: `--json` prints structured responses where supported; line breaks and control characters in summaries, titles, and errors escape. `computer wake` and `stop` exit 2 on Space refusal and 1 on other errors; `provider test`, missing `run show --step`, failed probes/scans, and migration mismatches exit nonzero.

## Command groups

`neha <group> --help` is the authority for flags and subcommands. Each command group delegates its domain rules to its owning specification:

| Command group | Scope | Owning specification |
| --- | --- | --- |
| `login`, `join`, `logout`, `whoami`, `session`, `authenticator`, `password`, `email`, `account`, `device`, `connect-qr` | Account auth, email change, linked identities, security, browser connect | [Identity](../identity/product.md) |
| `space`, `user`, `invitation` | Space lifecycle, Members, Space invitations | [Space](../space/product.md), [Identity](../identity/product.md) |
| `provider`, `model`, `catalog` | Providers, live discovery, Models, overrides, pricing, catalog | [Model](../model/product.md) |
| `bot`, `preference`, `rule` | Bots, Primary Bot, sharing, memory, file access, preferences, Approval rules | [Bot](../bot/product.md), [Memory](../bot/memory/product.md), [Approvals](../bot/approvals/product.md) |
| `computer`, `supervisor` | Local pairing/daemon, Hosted Computers, SSH Computers, Computer Grants, Supervisor | [Computer](../computer/product.md) |
| `chat`, `group`, `thread`, `file`, `search` | Chats, Groups, Threads, Canvas, Files, Search | [Messaging](../messaging/product.md), [Group](../messaging/group/product.md) |
| `run`, `subagent`, `approval`, `question`, `attention` | Run trace/plan/stop, Subagents, Approvals, Questions, authoritative attention list | [Bot](../bot/product.md), [Subagent](../bot/subagent/product.md), [Approvals](../bot/approvals/product.md), [Messaging](../messaging/product.md) |
| `board`, `task` | Standalone Boards, Grants, claimants, Canvas, Outputs, Tasks | [Board](../board/product.md) |
| `channel` | External Chat channel connections (WeChat ClawBot) | [Chat channel](../channel/product.md) |
| `standing-work` | Listing, viewing, pausing, resuming, running, deleting Automations (created in Chat or Group) | [Automation](../bot/automation/product.md) |
| `page` | Bot Page saving and User Page inspection, sharing, and deletion | [Library](../library/product.md) |
| `vault` | Vault templates, entries, secret replacement, Credential requests | [Vault](../vault/product.md) |
| `plugin`, `mcp`, `skill` | Space Plugin installs, MCP servers, Skills (no authoring/publishing commands) | [Plugin](../plugin/product.md) |
| `usage`, `quota` | Personal/Space Model and Hosted Compute usage, monthly Member quotas | [Billing](../billing/product.md) |
| `operator` | Account invitations, Accounts, Spaces, Deployment Models, credits, compute rate, mail test | [Identity](../identity/product.md), [Space](../space/product.md), [Model](../model/product.md), [Billing](../billing/product.md) |
| `serve`, `deployment`, `migrate-schema`, `migrate-db` | Hosting, offline backup/restore/recovery, Cluster migrations | [Space](../space/design.md), [Cluster](../space/cluster/design.md) |

### Providers

`neha provider` and `neha model` manage Space and `--personal` Providers, Models, defaults, and catalog refreshes without taking keys as CLI arguments ([Model](../model/product.md)). Custom endpoints take explicit `--metadata-vendor` only (never URL-inferred), `neha provider preview` writes nothing, and `neha model set`/`reset` apply sparse overrides.

### Chat

- **Chat sends & reads**: `neha chat send --cwd <path>` sets an existing absolute Local or SSH Computer folder as that Run's write root (Hosted and Groups refuse `--cwd`). `neha chat read` marks compaction boundaries without summaries, `neha chat list` marks revoked Bots `no longer available`, and `neha run show` marks granted-Computer actions `<tool> on <computer>`.
- **Groups & Threads**: `neha group read` and `neha thread list` list Threads newest-first; `--thread <id>` and `neha thread read` print oldest-first (Chats refuse Thread commands). `neha group canvas read|write` and `neha board canvas read|write` guard revisions.

### Chat channels

`neha channel list|connect wechat|status|target|set|disconnect` manage the User's WeChat connection (`--sync smart|wechat-only`, `smart` default) ([Chat channel](../channel/product.md)). `connect` prints the WeChat 8.0.70 ClawBot requirement, QR code, and text, exiting nonzero on refusal or expiry; a disabled channel prints `enabled: off` in `list` and refuses mutations.

### Pages

Only a Bot's Run token creates or updates a Page via `neha page save`. User credentials run `show`, `list`, `rename`, `delete`, and `share` (`--people`, `--space`, `--group`, `--board`, or private with none).

### Vault

`neha vault set|edit|replace|submit` support templates (`secret` default, `ssh`, `login`, `database`, `contact`, `custom` via `--schema-file`), `--field`/`--clear-field`, `--secret-file`/`--clear-secret`, Bot lists (`--all-bots`, `--bot`, `--no-bots`), and `--grant-entry`/`--ephemeral` on `submit` ([Vault](../vault/product.md)).

Secret values arrive solely via `NEHA_VAULT_VALUE`, `--secret-file`, or hidden prompts (file path prompt for `multiline`); a schema that declares no secret field needs no `--secret-file`. `list` marks unreadable entries `needs attention`, and `replace` repairs them or directs a public-only entry to `edit`.

### Running and operating a Deployment

- **Serving (`neha serve`)**: Starts single-Space or `--multi-space --domain <domain>` using `$NEHA_HOME/host/` and `$NEHA_HOME/spaces/<space_id>/`, refusing flat legacy homes and ignoring `NEHA_MASTER_KEY`. Local `--domain` or `NEHA_PUBLIC_URL` adds external HTTPS beside loopback; Hosted serves public origin alone.
- **Cluster serving**: Cluster `--role host|space|all` requires `NEHA_HOST_KEY`. Space roles require exactly one of `NEHA_WORKER_SUPERVISOR_URL` or `NEHA_WORKERS_DISABLED=true` (Host role exempt).
- **Offline backup & restore**: `neha deployment backup`, `verify`, and `restore` run stopped, refusing held Space locks, symlinks, missing host DBs, or newer schemas (`backup` refuses non-empty or inside-source targets). `restore` verifies SHA-256 digests, requires empty target or `--force`, and clears Sessions, invitations, handoffs, Operator tokens, email codes, Worker tokens, and Local pairings.
- **Offline account recovery**: `neha deployment reset-password` and `reset-authenticator` open stopped host databases without creating or migrating them and clear Account Sessions and handoffs atomically. With `NEHA_DATABASE_URL`, they recover PostgreSQL deployments, requiring a restart or WebSocket close before changes apply.

#### Database migration

- **`neha migrate-schema --expand|--contract`**: Runs Cluster PostgreSQL expand-and-contract rollout phases under the migration advisory lock using the schema-owner connection and `NEHA_PG_RUNTIME_ROLE`.
- **`neha migrate-db --data <root> [--dry-run] [--resume]`**: Migrates a stopped SQLite Deployment (`host/` and `spaces/<space_id>/`; refuses flat homes and held locks) using separate owner and runtime connections. Verifies sorted SHA-256 checksums and row counts, exiting nonzero on mismatch.

[Cluster design](../space/cluster/design.md#postgresql-expand-and-contract) owns expand-and-contract rollout gates and [offline database migration](../space/cluster/design.md#offline-database-migration) invariants.

## Gaps

- `neha run show --raw` reads internal Actions and does not print Record operations, Steers, Compactions, or the raw Event sequence.
- `neha vault set` saves no one-off entry; `neha vault submit --ephemeral` saves one in answer to a request.
- `neha vault list` filters by no template, Bot, or readable state.
- Standalone Board CLI commands (`board grant|archive|restore|canvas --doc|outputs`, solo/shared `board create`, `task create <board>`) remain unimplemented; `neha group board set` attaches Boards to Groups.
- Board flags on other commands (`page share --board`, `bot memory add --board`, and `--board` on `run list`, `subagent list`, `thread list|open`, `search`, and `question list`) remain unimplemented.
