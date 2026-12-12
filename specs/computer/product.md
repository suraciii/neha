# Computer

A Computer is where a Bot runs commands, file operations, managed processes, and screen actions while its loop and Record stay in the Space. [design.md](design.md) and [worker/design.md](worker/design.md) state technical boundaries.

## Authority

Owned by computer. Depends on [Space](../space/product.md) for reachability, on [Bot](../bot/product.md) for assignment, on [Identity](../identity/product.md#devices) for pairing, and on [Billing](../billing/product.md) for Hosted Compute admission and draining.

## Laws

1. Every Bot has one Home Computer, defaulting to its owner's Default Computer; unqualified Actions and all Watchers run there.
2. A Local Computer runs Neha and connects out; an SSH Computer runs no Neha and is dialed by the Space under the owner's approval rules.
3. Where Neha cannot set up an isolated environment, a Space offers no Hosted Computer; a Bot does only what its Computer supports.
4. A worker-backed Hosted Computer runs only while [Billing](../billing/product.md#admission) admits Hosted Compute, waking lazily on Computer tool, Hosted Watcher check, Watch, or Wake.
5. A Computer Grant applies only in the Computer owner's 1:1 Chat during a Run that owner started; revoking it blocks the next Action and waiting Approvals.
6. An exclusive Computer serves at most one Bot counted across Home Bots and Computer Grants.
7. Only a Computer's owner manages its grants, full access, resets, and deletions; a credential never appears in a Chat, Group, or Board.
8. At most one actor holds a Screen's keyboard and mouse at a time.

## Kinds

| Kind | Provider | Environment and Screen |
| --- | --- | --- |
| Local | User on a controlled machine | Machine's own files, logins, and software; single physical Screen when supported |
| SSH | User on an account-accessible host | Remote account's files and software over SSH; no Screen, folder grants, or full access |
| Hosted | Deployment infrastructure | Isolated Workspace, terminal, and browser; Worker-backed has Screen and start/stop, process-local has no Screen |

- **Default Hosted Computer**: every User receives one shared Default Computer automatically; it cannot become exclusive, be renamed, or be deleted, and the browser hides reset and sharing. On worker-backed Spaces, the owner sees it in Computers to Wake or Stop.

## Keeping files

- **Workspace storage**: Hosted Computers keep Workspaces in deployment storage across restarts, while Local Computers keep them on the machine with no Space copy. SSH Computers keep no Workspace and work directly in the remote tree.
- **Shared security boundary**: the Computer is the security boundary, so Bots on one Computer share files, logins, and display access. Hosted and Local Computers give each Bot its own Workspace directory, and shared Hosted Computers add a root `shared/` folder.
- **Reset and Conversation Files**: only the owner resets a Hosted Computer, clearing all Bot directories while keeping the Workspace root. Conversation Files cross between Workspace and Space only as copies ([Messaging](../messaging/product.md#files)).

## Assigning a Computer

| Sharing | Who MAY use it |
| --- | --- |
| Shared | Any of the owner's Bots |
| Exclusive | One Bot counted across Home and granted use; another Bot MAY use it only after making it shared |

- **Moving Bots**: an owner moves Bots across Hosted, Local, and SSH Computers in any direction ([Bot](../bot/product.md#moving-a-bot)). Moving to an SSH Computer requires revoking folder grants and full access first, and moving fails if the target path style cannot read recorded grants.
- **Process sharing and pending Approvals**: Local and Worker-backed Hosted Bots share the Computer's process namespace, while process-local Hosted gives each Run's shell its own namespace. Pending Approvals written before a move can Allow once but cannot write lasting rules or grants on the new Computer.

## Using a Bot on another Computer

A Computer's owner MAY grant one of their Bots a Computer Grant to a Local or SSH Computer beside its Home Computer. Granting a Hosted Computer is refused so no Worker wakes for a granted target.

- **Eligibility**: a Grant applies only when the Acting User owns both Bot and Computer, a Grant names `(Computer, Bot)`, and the Conversation is that owner's 1:1 Chat. That owner MUST have started the Run directly (never an Automation or Subagent).
- **Lazy targeting**: a Run reaches a granted Computer only when an Action names it and never blocks Messages or wakes it at Run start. An offline Local Computer fails with a readable error before any Approval card.
- **Per-Computer rules**: each Computer keeps its own Approval rules, folder grants, full access, and screen generation. Home Allow rules never cover granted Computers, and pre-Grant records cover only the Home Computer.
- **Cross-Computer taint**: outside taint (MCP, another Computer, Subagent deliveries, or Watcher triggers) triggers one-time `cross_computer_pivot` on Home SSH or granted Local/SSH Computers (not Home Local). It guards `shell`, `write_file`, `run_skill_script`, `process_start`, and text `process_write`, never lasts, and skips no Minimal or Auto gate.
- **File transfer and revocation**: `transfer_file` copies up to 16 MiB across Computers after source-read and destination-write checks, ALWAYS asking once regardless of taint (refusal writes nothing). Revoking a Grant stops the next Action targeting that Computer without affecting Home Computer, memory, or Chats.

## Adding a Local Computer

- **Pairing and reach**: a signed-in User pairs a machine they control ([Identity](../identity/product.md#devices)); it connects out to the Space, listens on no port, and MAY run locally or remotely. One machine MAY serve several Spaces with separate pairings and Workspaces; only the owner sees each Computer.
- **Presence and cold start**: paired Computers show online or offline (sleeping Workers show offline) and report no access or fence before their first greeting. Offline Computers keep Bots and memory; Messages start Model turns immediately, Local tools fail pre-Approval, sleeping Workers wake lazily, and active Runs keep their starting Computer ([design.md](design.md#moving-a-bot)).

## Adding an SSH Computer

- **Setup and pinned key**: owners add up to 20 SSH Computers in Computers settings or via `neha computer ssh add`. Setup shows the host key's SHA-256 fingerprint first and tests credentials only after confirmation.
- **Key changes and edits**: host or port changes MUST confirm the new fingerprint, and key mismatches refuse without sending credentials. Leaving credentials blank on edit keeps the stored credential.
- **Read-only and Approvals**: read-only SSH Computers refuse `shell`, `write_file`, `run_skill_script`, and `transfer_file` writes. Writable ones ask before executing or writing (`Always allow` binds to `(Bot, Acting User, Computer)`), and Watchers require an Allow rule ([Automations](../bot/automation/product.md#triggers)).
- **Capabilities and paths**: SSH Computers have no Screen, folder grants, or full access, and MAY serve as Home or granted Computers. An optional default remote directory MUST be absolute (empty uses login directory); Conversation Files and `neha` CLI commands are unavailable (use `transfer_file` up to 16 MiB).
- **Egress and status**: SSH Computers obey Deployment private-endpoint and allowlist policies and are refused when tenant egress uses an HTTP proxy. States are Ready, Connected, and Unreachable (actions on Unreachable fail naming the reason); editing settings or credentials stops in-flight Runs, and deleting removes the credential.

## Worker-backed Hosted Computers

- **Quotas and local Supervisor**: Users create worker-backed Hosted Computers up to per-User and per-Space quotas (Owner or Admin configurable; Operator defaults apply). Local Spaces MAY pair with an explicit `neha supervisor` Docker Supervisor (never started by the desktop app), keeping Worker isolation and local-bridge reach without changing Local Computer pairing.
- **Wake lifecycle**: states are Asleep, Starting, and Awake; a Computer tool, Hosted Watcher check, Watch, or Wake wakes the Worker while textual or waiting Runs do not. Wake holds awake 10 minutes without work, and live Computer demand, active managed process sessions, or a watched Screen prevent idle sleep.
- **Billing gates**: Wake, Watch, Hosted Watcher checks, and the first Computer tool check [Billing admission](../billing/product.md#admission); `always_on` yields to [Billing drains](../billing/product.md#draining). Computer views display wake time and drain reason.
- **Admin visibility and live stop**: Space Owners and Admins see a read-only list of all Hosted Computers (owner, name, Default mark, state, Bots). They MAY live-stop any Worker (refused on `always_on`); in-flight Computer Actions fail or become unknown while textual Runs continue.
- **Rename and delete**: owners MAY rename non-Default Hosted Computers and delete empty non-Default ones (removing Worker and Workspace). Default Computers are never renamed or deleted.

## The panel

Worker-backed Hosted Computers give each Bot a Screen and browser profile (showing Asleep, Setting up, or Awake); process-local Hosted and SSH Computers have no Screen.

- **Local Screen status**: Local Computers report pixel screen capability (X11 on Linux; unlocked primary display on Windows and macOS 14+ with Screen Recording), app-control readiness, and OS permissions independently. The desktop menu displays status and can stop the Local Computer and remote sessions while preserving pairing and Workspace.

| Action | Effect |
| --- | --- |
| Watch | User views the Screen while Bots keep working; closing the last Local watch stops capture |
| Take control | User claims keyboard and mouse (requires verified Local input); Bots on that Screen wait on Screen and app Actions while other work continues |
| I'm done | Returns control so waiting Bots re-observe the Screen and resume |

- **Control ownership**: at most one User holds control at a time (others only watch), across all Bots sharing a Local physical Screen. Control survives client reconnects, auto-returns after a watch-idle grace, and resets on Space restart; Bots whose observation predates a control change MUST re-observe before input.
- **Control requests and layout**: a Bot MAY send a Control request Card (`Take control` or `Not now`); accepting while already holding control resumes on `I'm done`. [Client](../client/product.md#the-computer-panel) owns the wide-Chat Computer panel anatomy and copy.

## Permissions

Local Computers report the OS permissions their screen and app actions require (empty if none; Hosted Computers report none; [design.md](design.md#permissions) owns kinds and states). Owners grant permissions only in the Computer's own OS settings, never remotely, and the Space refreshes connected observations.

## Local application control

- **Scope and tools**: owner-only on Local Computers (never Hosted) when the pinned native driver is ready and required OS permission (`accessibility` or `atspi`) is granted, independent of pixel screen capability. Offers `app_windows`, `app_snapshot`, `app_click`, `app_type`, `app_set_value`, and `app_scroll` (no `app_key`).
- **Approvals**: the first application-control Action asks with `first_app_control` (Allow covers the Run). Always allow covers only those six tools for `(Bot, Acting User, Computer)`, separate from shell rules.
- **Refs and targets**: qualified refs bind to the Bot's latest snapshot and window process; stale, changed, or missing targets fail closed requiring a fresh window list and snapshot. Neha, the desktop app, driver/helper children, and unverifiable processes are refused.
- **OS grants and background limits**: macOS TCC applies to the OS-identified responsible process (signed app vs Terminal MAY differ), and newly granted permissions require reconnect. Unfocused background operation depends on the platform backend and remains unverified until real-machine checks pass.

## What a Bot can do

- **Granted folders**: new Local Computers start in granted folders, writing only to Workspace, read-write grants, and the run working directory. They read those plus read-only grants, selected toolchain, and system runtime, keeping the machine user's home unreadable.
- **Full access and capabilities**: full access disables the sandbox and exposes the machine user's files, pairing, and CLI tokens under owner consent while keeping the approval gate. Clients offer only declared capabilities, and owners can always revoke grants or disable full access.
- **Protected paths**: Computer config and user-sensitive paths (`~/.ssh`, cloud credentials, keychains, browser profiles) stay unreadable even inside grants and refuse cards. Standing grants or run directories containing a protected path fail; one-off answers MAY name such a parent for file tools only while refusing protected children, and outside reads ask.
- **Windows fence (`Experimental`)**: shells run under a Low-integrity read-and-write restricted token requiring PowerShell 7 (`pwsh`, failing startup closed if absent). Computer config is hidden via a mandatory label and daemon checks, and Bot folders reject hard links, reparse points, and special files.
- **Windows ACL bounds**: existing-entry ACE and label updates run within a bounded scan and fail closed past that bound. One-off changes revert on command end, while standing write grants retain capability ACEs and Low labels after revoke (`Experimental` deviation).
- **Path styles**: Windows Computers fold `/` to `\`, uppercase drive letters, compare ASCII case-insensitively on `\` boundaries, and exclude drive roots from grants. They refuse UNC, device, drive-relative, `..`, NUL, and trailing space or dot names, asking on unsafe case comparisons.

## Long-running processes

Computers MAY run managed long-running processes and PTY sessions under the same Workspace and access fence as `shell` (builds, dev servers, test suites, interactive CLIs, and coding agents).

- **Operations**: start a process or PTY session, read incremental output by cursor without flooding context, send mid-flight input or interrupt signals, stop the process tree cleanly, and wake on exit.
- **Lifecycle**: protocol-neutral (tool workflows live in Skills). Active sessions keep a worker-backed Hosted Computer awake and end on Billing drain, channel disconnect, explicit stop, or Run end unless detached.

## Credentials

Local Computers use the machine's own logins. Under granted folders, owners MAY explicitly bridge an installed CLI login directory (such as `~/.codex` or `~/.pi`) without granting full access.

| Source | Behavior |
| --- | --- |
| `secret` Vault entry | Space injects values into action environment (or file for `multiline` values) for permitted Bots and scrubs every result |
| Take control | User signs in interactively on the Screen, keeping the session on that Computer |

## Revoking a Local Computer

The owner MAY revoke a Local Computer's access, deleting its machine credential and disconnecting its daemon so the machine MUST pair again. The Computer record remains offline with its Bots assigned until a later pairing creates a new Computer.

## Gaps

- A background process lifecycle that outlives its Run is not yet implemented; every managed process session ends with its Run.
- Explicit Local Computer bridging for existing CLI login directories (such as `~/.codex` or `~/.pi`) under granted folders is not yet implemented.
- A process-local Hosted Computer has no on-demand stop and remains always awake.
- Removing the last Bot from a Hosted Computer does not remove its Worker or Workspace root.
- Saving and restoring a Workspace, multiple displays, and revoking a Hosted Computer credential are not yet specified.
- Local application control and Windows/macOS Local viewing and remote input still require completed real-machine acceptance checks.
- Whether the Space refuses resetting the Default Computer is undecided; the browser hides reset while the CLI still allows it.
