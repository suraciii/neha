# Computer

[product.md](product.md) states observable Computer behavior. This page states channel framing, Workspace, Grant, SSH, platform isolation, Screen, application-control, and permission boundaries; [worker/design.md](worker/design.md) owns the Supervisor protocol, Billing gates, Kubernetes Supervisor, and Docker Workers.

## Authority

Owned by computer. Depends on [Space](../space/design.md) for connections, storage, and sealed SSH credentials (`space_secrets`, never Vault), on [Identity](../identity/design.md#codes) for pairing, and on [Billing](../billing/design.md) for Hosted Compute admission and draining.

## Laws

1. Control and data share one outbound Computer channel; Screen streams use separate authenticated WebSockets and never share the control connection.
2. Channel loss marks all in-flight actions `unknown` and cleans up every running command or managed process tree, except detached background processes.
3. `shell` uses separate stdout and stderr pipes, while a managed PTY combines terminal output on one stream; ending either stops its process tree within platform limits.
4. A Workspace holds no Space Record, memory, or Space credential; Conversation Files live in the Space and cross only as copies.
5. MCP tools never execute on a Computer; they run on the Space host (`stdio`) or remotely (`streamable-http`) and reach Computers only through Bot Actions.
6. A Vault secret reaches a Computer only for an Action that uses it and is scrubbed from every output, including across managed-process read boundaries.
7. An SSH Computer credential lives only as sealed ciphertext in `space_secrets`, never in Events, logs, Vault, Workers, or Bot context.
8. Every Screen control transition commits to the Record under the Screen guard before dispatch and increments a monotonic control generation.

## The channel

- **Outbound link and versions**: Local daemons and Workers open one outbound connection for commands, files, and process streams without listening on any port, reporting the Space origin for shell helpers. Spaces accept channel version 14 and adjacent `N-1` during Cluster rolling upgrades, sending `HostFrame::Cancel` (v12+) on timeout or Run stop.
- **Managed process framing (v14+)**: `ProcessStart`, cursor reads (waiting on output or exit), `ProcessWrite` (text, interrupt, or EOF), `ProcessStop`, session listing, and Run cleanup run beside the serial action worker. Waiting reads never block `shell` or file actions, and v13 Computers receive a readable refusal without process frames.
- **Process scrubbing and ownership**: Spaces withhold stream tails until secret scrubbing spans read boundaries and keep process-local sessions in a Space-owned manager. Run completion, Billing drain, Worker stop, or disconnect terminates the session tree.
- **Greeting capabilities**: greetings declare granted folders, full access, `sandbox` fallback, `path_style` (default `posix`), `supports_cwd` (from grants), `supports_screen` (default true only for worker-backed Hosted), and `permissions` (default empty). `supports_local_viewing`, `supports_local_control`, and `supports_app_control` all default to false.
- **Disconnect and permission notices**: Spaces keep the last declared access statement after disconnect (unknown before first greeting allows none), while `ComputerView.screen`, `ComputerView.app_control`, and `permissions` MUST be cleared on disconnect. `DeviceFrame::Permissions` replaces live permissions, `query_permissions` refreshes them, and `computer_changes` subscribers receive authorized `computer_changed` notices.

## The workspace

- **Hosted and Local**: Hosted keeps Workspaces in deployment storage (Space-home path for process-local; Supervisor-mounted `/workspace` with deployment-relative ID for Worker-backed, where Space MUST NOT touch Worker disks). Local keeps Workspaces under an owner-configurable root (pairings MAY omit it); both create per-Bot directories lazily, and shared Hosted adds `shared/` (`../shared/`).
- **SSH and Files**: SSH Computers create no Workspace or Bot directory and resolve relative paths from their recorded remote directory (approved writes MAY create parent directories). Conversation Files cross Workspace and Space only as copies ([Space storage](../space/design.md#storage)).

## Moving a Bot

A move commits an Authority Event; in-flight Runs stay on their starting Computer while new Runs use the target.

- **Preconditions and aftermath**: moves require owner ownership, exclusivity compliance, and path-style compatibility with recorded grants (refusing mismatches until grants are revoked). Working files do not migrate, and pending Approvals allow once only without writing lasting rules or grants on the new Computer.

## Credentials and revocation

A Local pairing reserves its token and finalizes it before publishing the Computer, reconciling crashes on next start. Owner revocation deletes the token and all restorable pairing rows, closes the channel, and serializes with channel registration so racing handshakes fail; later pairings create a new Computer.

## Computer Grants

- **Grant events**: Authority Events `neha.computer.grant.added` and `neha.computer.grant.removed` name `(Computer, Bot)` authored by the owner of both. They enforce exclusivity and clear on Bot or Computer deletion or move onto that Computer.
- **Per-Computer records**: records scope `BotView::computer_access`, `RunAccess`, `ActionStarted`, and Approval rules `(user, Bot, Computer, effect, tool, prefix, script, server)` per Computer (pre-Grant records replay onto Home only). Local Grants reuse existing channel frames without daemon changes, and Hosted Grants are refused.
- **Lazy binding and gate**: Runs bind Home on first tool, granted Local only while online (failing pre-card offline), and granted SSH on demand. The same predicate (owner of both, active Grant, attended 1:1 Chat) gates prompt, tool offer, Approval, and dispatch.
- **Cross-Computer taint**: outside taint (MCP, another Computer, Subagent deliveries, or Watcher triggers) guards Home SSH and granted Local/SSH Computers (not Home Local) with one-time `cross_computer_pivot`. It covers `shell`, `write_file`, `run_skill_script`, `process_start`, and text `process_write`, never lasts or skips Minimal/Auto, and `transfer_file` ALWAYS asks regardless of taint.

## SSH Computers

An SSH Computer is reached over SSH and SFTP with no Neha daemon (`sandboxed: false`, no Screen, app control, folder grants, or full access, POSIX paths).

- **SL1 (Sealed credential)**: stored only as ciphertext in `space_secrets` keyed by Computer ID, never in Events, Bot context, logs, model text, Vault, or Workers. Computer MUST NOT depend on Vault.
- **SL2 (Pinned host key)**: creation and host/port changes MUST verify the SHA-256 host-key fingerprint via a credential-free handshake (`none` auth probe) before recording. Every connection compares the pinned fingerprint and fails closed on mismatch without sending credentials.
- **SL3 (Egress and DNS pinning)**: when `allow_private_endpoints` is false, resolve the hostname first, retain only public and Operator-allowlisted IPs, and dial only verified IPs. When tenant egress uses `NEHA_OUTBOUND_PROXY`, the Space MUST refuse SSH Computers even if private endpoints are enabled because raw TCP cannot use the HTTP proxy.
- **SL4 (Read-only and `ssh_action`)**: read-only refuses `shell`, `write_file`, `run_skill_script`, and `transfer_file` writes pre-dispatch; writable asks `ssh_action` (except `transfer_file` cross-Computer cards), never skipped by Minimal or Auto. Always allow binds strictly to `(Bot, Acting User, Computer)`, and relative paths escaping or lacking a base directory cannot match or create Allow rules.
- **SL5–SL7 (Billing, injection, lifecycle)**: SSH actions incur no Compute session (`SL5`) and MUST NOT inject `NEHA_BOT_TOKEN`, Vault variables, secret files, or `neha` CLI prompt guidance (`SL6`). Spaces never pre-connect (`SL7`), close idle connections after 5 minutes, stop in-flight Runs on edit/delete/leave, and drop credentials on delete or leave.
- **Execution and privacy**: actions run without a PTY (`cd -- … &&`, stdin scripts, SFTP with Local limits), bound streaming reads, and mark mid-action drops `unknown` without replay. Non-owners see only kind and state (never host, account, fingerprint, or error), and remote error text never enters results.

## Isolation

A Computer is the isolation boundary; Bots on one Computer share files and logins, process-local Hosted shells get per-Run PID namespaces, and Workers rely on their runtime boundary ([worker/design.md](worker/design.md#kubernetes-supervisor)).

- **Path sets**: `system_hidden` (Computer config, probed by Neha) stays distinct from `protected_paths` (`~/.ssh`, cloud credentials, keyrings, browser profiles). Protected paths are never created, probed, ACL-marked, or granted, failing with `the path is hidden from this Computer`.
- **Toolchains and grant bounds**: `toolchain_read_roots` covers pure runtimes only, excluding mixed parents (`~/.cargo/credentials.toml`, `~/.npmrc`, `~/.pypirc`). Standing grants or run directories containing a protected path fail; one-off answers serve file tools only and refuse protected children.
- **Allowlist and snapshots**: granted greetings report Workspace, toolchain, system roots, refused paths, excluded home, and ASCII case folding. Spaces send the current owner grant snapshot beside pinned Run access to separate standing grants from one-off answers; granted Bot dirs reject hard links, symlinks, and special files.
- **Path styles and Approval scope**: Approval Cards store target path style and raw normalized scope separately from display text (legacy Cards allow once only). Windows excludes drive roots and rejects UNC, device, drive-relative, `..`, NUL, and trailing space or dot components.

| Path style | Accepted folder form | Comparison |
| --- | --- | --- |
| `posix` | Absolute `/...` paths (exact component names) | Case-sensitive, `/` boundaries |
| `windows` | Drive-letter absolute paths (`/` folded to `\`, uppercased drive) | ASCII case-insensitive, `\` boundaries |

- **Linux Local and process-local Hosted**: minimal rootfs mounts system dirs RO with private `/dev`, `/proc`, `/tmp`, `/dev/shm`, private IPC, and fresh session (PTY omits `--new-session` to retain `/dev/tty`). Only Bot dir, RW grants, and run dir are RW; remaining paths remount RO, excluding home and `/run`, with PID-namespace containment and host network for process-local `neha` helpers.
- **macOS Local policy**: Seatbelt denies user home, AppleEvents, login keychain, and launchd/X11 sockets, allows toolchain, RO/RW grants, Bot/run dirs, and private tmp, then denies hidden/protected paths and external process signaling. Path-based Seatbelt allows post-start directory swaps.
- **macOS probe and cleanup**: startup probe verifies Bot write, outside-write block, config/home/protected read block, and toolchain read using config-root markers only, failing closed on error. Cleanup kills the process group and tracks descendants by PID and start time.
- **Windows token (`Experimental`)**: Low-integrity read-and-write restricted token requiring `pwsh` (PowerShell 5.1 fails closed) with restricting SIDs for logon, Everyone, Users, and per-folder capability SIDs. Each standing RO grant gets its own SID so offline revoke blocks reads; default DACL carries capability for pipes, and `%APPDATA%` redirects into the Bot dir.
- **Windows handles and ambient check**: verified non-reparse handles (`NtCreateFile`/`NtQueryDirectoryFile`) reject hard links, reparse points, and special files within a 10,000-entry / depth-8 scan, failing closed past bound. Before Low labeling, the daemon checks root and descendants for ambient write grants to Everyone, Authenticated Users, or logon SID.
- **Windows rollback**: ACL or token setup failures and one-off root cleanups restore changed descriptors in reverse order, excluding created files. Standing write grants retain capability ACEs and Low labels after revoke (`Experimental` deviation), while legacy Workspace-SID RO ACEs clear after one upgraded Action or `icacls`.
- **Windows launch**: shells spawn via `CreateProcessAsUserW` (`CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT`, pipe-only inheritance, kill-on-close Job), never falling back to an unrestricted shell. `NEHA_ALLOW_UNSANDBOXED_COMPUTERS` remains for legacy `sandbox: false` binaries.
- **Windows read hiding**: config dirs carry Medium `NO_READ_UP | NO_WRITE_UP` probed by the Low shell; if Windows refuses or leaks, the write fence stays active and read hiding reports unavailable. Profile-public dirs, DPAPI, and Credential Manager remain unisolated.

## Lifecycle

- **Creation and reset**: Default Computers are created on first need and additional Hosted Computers by their owner. Reset clears Workspace entries keeping the root idempotently only with zero queued, running, or waiting Runs, blocking new Runs and writing no Event.
- **Deletion and status**: owners delete empty non-Default Hosted Computers (Supervisor delete + `neha.computer.deleted`; failed append allows recreation) or unused SSH Computers (zero Bots, Grants, or active Runs). Local and Worker presence follows channel state, process-local is always online, and SSH tracks `ready`, `connected`, or `unreachable`; see [worker/design.md](worker/design.md).

## The screen

- **Hosted vs Local streams**: Worker-backed Hosted gives each Bot a Screen and persistent browser profile (asleep Workers still advertise Screen so Watch wakes them); Local shares one physical Screen. Picture frames cross read-only WebSocket relays without Space interpretation; Local viewers run in-memory RFB 3.8 (`None` auth, no TCP port, Raw/JPEG 21, discarding RFB input/clipboard).
- **Desktop self-status**: Local watch ends on capture failure or all-black frames. Desktop shells match pairing Computer IDs and read daemon stderr diagnostics to display self-status and `screen_viewers` without loading noVNC.
- **Local watch**: requires active `supports_screen`, `supports_local_viewing`, and ownership of Bot and Computer. Linux probes X11, while Windows and macOS verify an unlocked non-black primary display.
- **Local control**: requires `supports_local_control` (capture, mapping, injection, target ownership; macOS also Accessibility) and checks target PID before every event, excluding Neha and unverified targets. X11 uses `_NET_WM_PID` plus grab probes (noting drag grab-change limits), and daemons release held keys and buttons on release, disconnect, or expiry.
- **Control guard**: control is User-owned across reconnects, keeps Workers awake including reconnect grace (retried with capped wait on store failure), and resets on Space restart. Every transition commits `neha.computer.control` (`moved` on Bot move), `neha.run.waiting`, and `neha.run.resumed` under the Screen guard before dispatch.
- **Control generation**: transitions bump a monotonic generation shared across Local Bots (resume bumps none), screenshots stamp start generation, and input validates generation at Space and Computer. Held Hosted Bots stand aside pre-Action and restart their Step on resume.
- **Independent discovery**: Local daemons probe screen and app-driver readiness independently before greeting. Newly granted OS permissions require reconnect; a permission refresh MUST NOT toggle `supports_app_control`.

### Local application control

- **Pinned driver**: executes only `agent-desktop` 1.4.0 from `<config_directory>/agent-desktop/1.4.0/` with helpers beside it after SHA-256 manifest verification (no FFI archives or crates.io 0.1.3). Desktop shell uses `<Electron userData>/computer`, checks and repairs in background, reconnects after repair, and refuses startup if saved pairing Space address mismatches.
- **Offer gate**: Space offers `app_windows`, `app_snapshot`, `app_click`, `app_type`, `app_set_value`, and `app_scroll` only for the owner's Local Computer with `supports_app_control: true` and **exactly one** `granted` `accessibility` or `atspi` entry. Empty lists MUST NOT enable it, pixel screens are optional, Hosted refuses it, and `app_key`/`AppKey` is refused (`press --window-id` cannot bind process instance).
- **Approval gate and macOS TCC**: first `App*` action asks `first_app_control` (Allow = Run; Always allow = six `App*` tools only for `(Bot, Acting User, Computer)`). The daemon runs the driver at ordinary integrity, uses only the driver-reported macOS Accessibility state, and MUST NOT infer TCC grants from parent, bundle identity, or earlier launches.
- **Ref binding**: qualified refs bind to live channel, latest snapshot generation, window ID, PID, and process instance, re-verifying OS window inventory on snapshot and before each input action. New snapshots replace previous ones, failures clear usable state, disconnect invalidates all refs, and mismatches fail closed.
- **Self-exclusion**: window enumeration excludes the daemon, `NEHA_DESKTOP_PID`, processes prefixed `neha` or `electron`, and all descendants and helpers. Unverifiable ancestry is refused.

## Permissions

| Platform | Permission kinds | Notes |
| --- | --- | --- |
| macOS | `accessibility`, `screen_recording` | Reports `granted`, `denied`, or `unknown` |
| Linux | `atspi`, `portal_screencast` | Reports `granted`, `denied`, or `unknown` |
| Windows | `accessibility` | Emitted only when UIA is ready and granted; otherwise empty |

Permissions are Computer-reported only (Space never judges them), omit kinds foreign to the platform, and treat `unknown` as unobservable rather than denied. Disconnecting clears live permission observations.

## Gaps

- SSH host-key verification runs on initial key exchange only; live server-initiated re-keying is not re-verified (idle connections close before client re-keying).
- A read-only SSH Computer is enforced by the Space before dispatch; nothing on the remote host enforces read-only access.
- SSH Computers are unavailable while tenant egress delegates to an HTTP proxy because raw TCP SSH cannot traverse it.
- Removing a Bot's Workspace directory on Bot deletion is not yet implemented, and Workspace save/restore and provider-backed Hosted Computers are not specified.
