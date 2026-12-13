# Computer

A Computer runs a Bot's commands, files, managed processes, and screen actions while its loop and Record stay in the Space. [design.md](design.md) and [worker/design.md](worker/design.md) state technical boundaries.

## Authority

Owned by computer. Depends on [Space](../space/product.md) for reachability, [Bot](../bot/product.md) for assignment, [Identity](../identity/product.md#devices) for pairing, and [Billing](../billing/product.md) for Hosted Compute admission and draining.

## Laws

1. Every Bot has one Home Computer, defaulting to its owner's Default Computer; unqualified Actions and all Watchers run there.
2. A Local Computer runs Neha and connects out; an SSH Computer runs no Neha and is dialed by the Space under the owner's approval rules.
3. Where Neha cannot set up an isolated environment, a Space offers no Hosted Computer; a Bot does only what its Computer supports.
4. A worker-backed Hosted Computer runs only while [Billing](../billing/product.md#admission) admits Hosted Compute, waking lazily on Computer tool, Hosted Watcher check, Watch, or Wake.
5. A Computer Grant applies only in the Computer owner's 1:1 Chat during a Run that owner started; revoking it blocks the next Action and waiting Approvals.
6. An exclusive Computer serves at most one Bot counted across Home Bots and Computer Grants.
7. Only a Computer's owner manages its grants, full access, resets, and deletions; a credential never appears in a Chat, Group, or Board.
8. At most one actor holds a Screen's keyboard and mouse at a time.

## Kinds and files

| Kind | Provider | Environment and Screen |
| --- | --- | --- |
| Local | User machine | Machine files, logins, software; single physical Screen when supported |
| SSH | Remote account | Shell and SFTP over SSH; no Screen, folder grants, or full access |
| Hosted | Deployment | Isolated Workspace and browser; Worker-backed adds Screen and start/stop |

- **Default and Workspaces**: Each User's shared Default Hosted Computer cannot become exclusive, be renamed, or be deleted. Hosted Workspaces live in deployment storage, Local ones on the machine, SSH keeps none; Bots on one Computer share its security boundary, and Conversation Files copy across ([Messaging](../messaging/product.md#files)).

## Assigning a Computer

| Sharing | Who MAY use it |
| --- | --- |
| Shared | Any of the owner's Bots |
| Exclusive | One Bot across Home and Grants; switch to Shared before adding another |

- **Moving Bots**: Owners move Bots across Hosted, Local, and SSH Computers ([Bot](../bot/product.md#moving-a-bot)). Moving to SSH requires revoking grants and full access first, incompatible path styles refuse, and pre-move Approvals allow once without persisting rules.

## Using a Bot on another Computer

An owner MAY grant a Bot a Computer Grant to a Local or SSH Computer; Hosted Grants are refused so Workers never wake for granted targets.

- **Scope and taint**: Grants require ownership of both Bot and Computer in an owner-started 1:1 Chat (never Automations or Subagents), fail pre-Approval offline, and keep per-Computer rules. Outside taint triggers one-time `cross_computer_pivot` on Home SSH and granted Local/SSH Computers (not Home Local) without lasting or skipping Minimal/Auto; `transfer_file` (≤ 16 MiB) ALWAYS asks once.

## Adding Local and SSH Computers

- **Local Computers**: Users pair outbound machines ([Identity](../identity/product.md#devices)); one machine MAY serve multiple Spaces, owner-visible only. Offline Computers keep Bots and memory: Messages run Model turns, Local tools fail pre-Approval, and active Runs keep their starting Computer ([design.md](design.md#moving-a-bot)).
- **SSH Computers**: Owners add up to 20 SSH Computers after confirming the SHA-256 host-key fingerprint (host/port edits re-confirm; mismatches fail closed). Read-only refuses writes, writable asks per action (Watchers need an Allow rule), Conversation Files are unavailable, and egress obeys Deployment policy ([design.md](design.md#ssh-computers)).

## Worker-backed Hosted Computers

- **Quotas and wake**: Users create Computers up to quotas; Local Spaces MAY pair an explicit local Docker Supervisor (never launched by the desktop app). States are Asleep, Starting, and Awake; Wake holds 10 minutes, live tools, Watchers, Watch, or process sessions prevent sleep, and textual/waiting Runs never wake Workers.
- **Billing and Admins**: `always_on` yields to [Billing drains](../billing/product.md#draining). Owners and Admins list all Hosted Computers and MAY live-stop non-`always_on` Workers; owners rename or delete empty non-Default Computers.

## The panel and application control

Worker-backed Hosted Computers give each Bot a Screen and browser profile; Local Computers share one physical Screen ([design.md](design.md#the-screen), [Client](../client/product.md#the-computer-panel)).

| Action | Effect |
| --- | --- |
| Watch | View Screen while Bots work; closing the last Local watch stops capture |
| Take control | Claim keyboard and mouse; Bots pause Screen/app Actions while other work continues |
| I'm done | Return control so waiting Bots re-observe and resume |

- **Control and permissions**: Control survives reconnects, auto-returns after idle grace, and resets on Space restart; Bots MUST re-observe after control changes and MAY send Control request Cards. Local Computers report OS permissions granted only in OS settings ([design.md](design.md#permissions)).
- **Local application control**: Owner-only on Local Computers when permitted, asking `first_app_control` first (Always allow covers only app-control tools for `(Bot, Acting User, Computer)`). Stale targets fail closed; Neha, desktop app, and unverifiable processes are refused ([design.md](design.md#the-screen)).

## What a Bot can do

- **Granted folders and full access**: New Local Computers start in granted folders, writing only to Workspace, RW grants, and run directory while keeping the user's home unreadable. Full access disables the sandbox under owner consent while keeping Approvals; owners MAY revoke anytime.
- **Protected paths and fences**: Computer config and user-sensitive paths (`~/.ssh`, credentials, keychains, browser profiles) stay unreadable even inside grants and refuse standing grants; outside reads ask. Platform fencing boundaries (`Experimental` on Windows) live in [design.md](design.md#isolation).

## Processes, credentials, and revocation

- **Processes and credentials**: Computers run managed processes and PTYs under the `shell` fence, ending on drain, disconnect, stop, or Run end. Local Computers use machine logins, Vault injects permitted secrets, and Take control supports interactive sign-in.
- **Revocation**: Revoking a Local Computer deletes its credential and disconnects it while keeping its offline record until a new pairing.

## CLI login bridges

An owner MAY let one Bot drive a coding-agent CLI (`codex`, `pi`, or `claude-code`) the machine's user already signed in to, without granting full access. The bridge stores only the preset on the Bot's Local Computer, never a host path.

- **One minimal file**: the daemon reads only that CLI's minimal auth file (`~/.codex/auth.json`, `~/.pi/agent/auth.json`, or `~/.claude/.credentials.json`). It copies the file into a process-private `0700` directory, makes the copy read-only, and points `CODEX_HOME`, `PI_CODING_AGENT_DIR`, or `CLAUDE_CONFIG_DIR` at it.
- **Never the directory**: the daemon MUST NOT copy or mount the login directory, `settings.json`, `config.toml`, `extensions/`, `sessions/`, or `projects/`. The copy lives with the action, or with a managed session's record until it is removed after the command ends.
- **No token or host path in output**: the copied credentials MUST be scrubbed from the whole output before truncation, including managed-process reads. A refusal names only the preset and reason, so printing a staged file carries no token or machine path into the Record or the Model.
- **Safe refresh**: the daemon re-reads the staged login before every answer and accumulates each token it saw. An unreadable login withholds the answer, and reads and stops are serialized per session.
- **Keychain-only logins fail closed**: on macOS, a login kept only in the Keychain cannot be read by a sandboxed shell. The daemon refuses with guidance to switch that CLI to file storage or to save an API key in the Vault.
- **Read cursors**: a managed-session read continues from the boundary the daemon answered. A cursor inside retained output is refused rather than answered from the middle of a token.
- **Always revocable**: the owner MAY remove a bridge in the Bot's Computer details or with `neha bot bridge remove`, and the next command runs without it. Removing or reducing the set never needs the newer daemon; adding one does.
- **Windows**: a Windows Computer declares no bridge capability, so the Space offers no switch and a bridge request is refused with a readable reason.

## Gaps

- A background process lifecycle that outlives its Run is not yet implemented; every managed process session ends with its Run.
- A process-local Hosted Computer has no on-demand stop and remains always awake.
- Removing the last Bot from a Hosted Computer does not remove its Worker or Workspace root.
- Saving and restoring a Workspace, multiple displays, and revoking a Hosted Computer credential are not yet specified.
- Local application control and Windows/macOS Local viewing and remote input still require completed real-machine acceptance checks.
- Whether the Space refuses resetting the Default Computer is undecided; the browser hides reset while the CLI still allows it.
