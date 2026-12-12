# Computer

[product.md](product.md) states observable behavior; [worker/design.md](worker/design.md) owns the Supervisor protocol, Billing gates, Kubernetes Supervisor, and Docker Workers. This page states channel, Workspace, Grant, SSH, isolation, Screen, app-control, and permission boundaries.

## Authority

Owned by computer. Depends on [Space](../space/design.md) for connections, storage, and sealed SSH credentials (`space_secrets`, never Vault), [Identity](../identity/design.md#codes) for pairing, and [Billing](../billing/design.md) for Hosted Compute admission and draining.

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

- **Versions and processes**: Spaces accept current and `N-1` channel versions, cancel stopped actions, and run managed processes beside serial actions (buffering tails across reads for scrubbing). Disconnects keep the last declared access statement (unknown allows none) and MUST clear live screen, app-control, and permission observations.

## The workspace

In Worker-backed mode, the Space MUST NOT touch Worker disks directly; per-Bot directories create lazily, and shared Hosted adds `shared/`. Idempotent reset requires zero active, queued, or waiting Runs and blocks new Runs; SSH creates no Workspace and resolves relative paths from its remote directory ([Space storage](../space/design.md#storage)).

## Moving a Bot

An Authority Event commits the move; active Runs stay on their starting Computer while new Runs bind the target. Working files do not migrate, incompatible grant path styles refuse, and pre-move Approvals never persist rules on the new Computer.

## Credentials and Grants

- **Pairing and revocation**: Local pairing commits its token before publishing the Computer (reconciling crashes on start). Revocation deletes credentials, closes the channel, and serializes against racing handshakes; later pairings create a new Computer.
- **Grant boundary**: Authority Events scope Grants to `(Computer, Bot)` and clear on deletion or move (Hosted refused). Access and Approval rules scope per Computer (pre-Grant -> Home) under one predicate gating prompt, offer, Approval, and dispatch.
- **Taint boundary**: Outside taint (MCP, another Computer, Subagents, Watchers) triggers one-time `cross_computer_pivot` on Home SSH and granted Local/SSH Computers (not Home Local). `transfer_file` ALWAYS asks regardless of taint.

## SSH Computers

SSH Computers connect over SSH/SFTP with no Neha daemon (`sandboxed: false`, POSIX paths, no Screen, app control, folder grants, or full access).

- **SL1 (Sealed credential)**: Ciphertext only in `space_secrets` keyed by Computer ID, never Events, logs, Vault, Workers, or Bot context; Computer MUST NOT depend on Vault.
- **SL2 (Pinned host key)**: Creation and host/port changes verify SHA-256 fingerprints via credential-free probe (`none`) before recording; every dial fails closed on mismatch before sending credentials.
- **SL3 (Egress and DNS pinning)**: When private endpoints are disallowed, resolve first and dial only verified public or allowlisted IPs. Refuse SSH Computers unconditionally when `NEHA_OUTBOUND_PROXY` is active.
- **SL4 (Read-only and `ssh_action`)**: Read-only refuses writes and execs pre-dispatch; writable asks `ssh_action` (except `transfer_file`), never skipped by Minimal or Auto. Always allow binds `(Bot, Acting User, Computer)`; escaping or unanchored relative paths cannot match or create Allow rules.
- **SL5–SL7 (Billing, injection, lifecycle)**: No Compute session (`SL5`); MUST NOT inject Run tokens, Vault values, secret files, or `neha` CLI guidance (`SL6`). Lazy connect with 5-minute idle close, edit/delete/leave stops Runs and drops credentials (`SL7`), drops mark `unknown`, and non-owners see only kind and state.

## Isolation

A Computer is the isolation boundary; process-local Hosted shells isolate PID namespaces, and Workers rely on runtime isolation ([worker/design.md](worker/design.md#kubernetes-supervisor)).

- **Protected paths**: `system_hidden` (Computer config, probed by Neha) stays distinct from `protected_paths` (`~/.ssh`, credentials, keyrings, browser profiles), never created, probed, ACL-marked, or granted. Pure toolchain roots exclude mixed credential parents; standing grants containing protected paths fail, while one-off answers serve file tools only and refuse protected children.
- **Grants and paths**: Spaces pass standing owner grant snapshots beside pinned Run access; Approval Cards store normalized scope and path style separately from display text (legacy Cards allow once). Granted Bot dirs reject hard links, symlinks, reparse points, and special files.
- **Linux and macOS fences**: Linux mounts minimal RO rootfs with private namespaces and writable Bot, RW-grant, and run dirs only (excluding home and `/run`). macOS denies home, protected paths, keychains, AppleEvents, and external signaling via a startup-probed sandbox failing closed on error.
- **Windows fence (`Experimental`)**: Runs Low-integrity restricted tokens requiring PowerShell 7 (no unrestricted fallback) with non-reparse, ambient-write, and bounded-tree checks. Setup failures and one-off cleanups roll back descriptors (standing write grants keep ACEs/Low labels); DPAPI and Credential Manager stay unisolated.

## The screen

- **Streams and control**: Screen relays carry no Space interpretation; Local capture opens no TCP port, discards input/clipboard, and ends on failure or black frames. Control survives reconnects, keeps Workers awake, and validates screenshot/input generations at Space and Computer.
- **Self-exclusion**: Local control checks target PID before every event and releases held keys/buttons on end. Enumeration and input exclude Neha, the desktop app, helpers, descendants, and unverifiable ancestry.
- **Application control gate**: Runs only a SHA-256 manifest-verified driver; Space offers six `App*` tools (never `app_key`) on the owner's Local Computer with `supports_app_control` and one `granted` `accessibility`/`atspi` entry. Hosted and empty lists refuse; permission refreshes MUST NOT toggle `supports_app_control`.
- **Application control refs**: First use asks `first_app_control`, and the daemon reports driver-observed permission without inferring TCC grants. Qualified refs bind channel, snapshot generation, window ID, PID, and process instance, re-verifying before every input and failing closed on mismatch or disconnect.

## Permissions

| Platform | Permission kinds | Notes |
| --- | --- | --- |
| macOS | `accessibility`, `screen_recording` | `granted`, `denied`, or `unknown` |
| Linux | `atspi`, `portal_screencast` | `granted`, `denied`, or `unknown` |
| Windows | `accessibility` | Emitted only when UIA is ready and granted; else empty |

Permissions are Computer-reported only, omit foreign kinds, treat `unknown` as unobservable rather than denied, and clear on disconnect.

## Gaps

- SSH host-key verification runs on initial key exchange only; live server-initiated re-keying is not re-verified (idle connections close before client re-keying).
- A read-only SSH Computer is enforced by the Space before dispatch; nothing on the remote host enforces read-only access.
- SSH Computers are unavailable while tenant egress delegates to an HTTP proxy because raw TCP SSH cannot traverse it.
- Removing a Bot's Workspace directory on Bot deletion is not yet implemented, and Workspace save/restore and provider-backed Hosted Computers are not specified.
