# Computer

[product.md](product.md) states what a Computer is for a User. This page states how a Computer connects to the Space and what passes between them.

## Authority

Owned by computer. A Computer's channel depends on [Space](../space/product.md) for the connection it makes and on [Identity](../identity/product.md) for the pairing that admits it.

A Hosted Computer depends on [Space](../space/product.md) for the Workspace it keeps and on [Billing](../billing/design.md) for the rate and admission of a worker-backed one.

An SSH Computer depends on [Space](../space/design.md#secrets) for the sealed row that holds its credential, and it does not depend on the Vault.

## Laws

1. A Local Computer and a worker-backed Hosted Computer connect out to the Space and listen on no port; an SSH Computer is dialed by the Space over SSH under the Deployment's outbound address policy and a pinned host key.
2. A Computer offers only what its owner granted.
3. A credential from the Vault reaches a Computer only when a Bot uses it.
4. A tool a Bot uses runs on the Bot's Computer, or the Space calls it on an MCP server.
5. One actor controls a screen at a time.
6. A Computer's control and its data share one outbound connection, and its screen never shares it.
7. The end of the control stream to the Space triggers process cleanup for every command except a process a Bot started in background mode.
8. A Bot's `shell` command runs on separate stdout and stderr pipes, while a managed PTY session combines terminal output on one pseudo-terminal stream. Ending either ends its process tree subject to the [platform cleanup boundary](#isolation).
9. A workspace holds no record, memory, or credential of the Space. A Bot's browser profile is the Bot's own working state, and it stays with the Bot's directory.
10. The Space holds every File, and a lost Workspace loses no File.
11. A Worker starts only while [Billing](../billing/design.md#admission) admits its Hosted Compute.

## The channel

A Local Computer runs Neha as a persistent process. The process holds one outgoing connection to the Space for control and data and listens on no network port.

A machine joins a Space by pairing; [Identity](../identity/design.md#codes) covers the local ticket, pairing code, and the machine token the paired Computer keeps. A Local Computer reports the Space origin it reaches in its greeting, and the Space gives that origin to the Bot's shell commands.

A Space-provisioned Worker receives its machine token from the Space and opens the same channel.

The channel carries commands, file reads and writes, process streams, and the Screen. A File's bytes cross it as their own exchange. A Hosted Computer runs its Actions in an environment the Space provides; a worker-backed or provider-backed Hosted Computer uses the same channel.

A Default Computer is the Hosted Computer its owner receives by default. A Default Computer is shared, and the owner MAY create additional Hosted Computers that are shared or exclusive.

The Space sends each action with an id, and the Computer answers that id with the action's result. Each action has a time limit, including one that moves a File's bytes, and an action that runs past its limit ends as timed out.

When the Space stops waiting because a time limit elapsed or a run stopped, it sends a `Cancel` frame to a Computer that supports it. The Computer drops queued work or stops the running action instead of blocking later requests.

A connection that ends makes every action in flight unknown. The process reconnects while it runs, and the Space shows the Computer offline until it does.

The greeting a Computer sends when its channel opens states whether its machine serves granted folders, whether it serves a Bot's full access, and whether it fences a Bot's run. A greeting that names neither takes both from its `sandbox` flag: a machine that fences its Bots serves both, and one that does not serves neither.

The Space keeps the statement after the Computer's channel drops, and its view carries it. Before a Computer's first greeting in this Space's process the Space knows nothing about its access, and shows and allows none of it. A client offers only the access the statement names, and a command that widens access past it is refused.

The greeting states whether the Computer declares screen-control support. For a Computer that does, the greeting carries `permissions`: each permission's `kind` and a `state`.

A `DeviceFrame::Permissions` frame replaces that list, and the Computer process MAY send one at any time. The Space keeps the last list after the channel drops, as it keeps the access statement.

A client's check asks the Space to read a Computer's permissions again. The Space asks the Computer, and the Computer answers with a fresh `DeviceFrame::Permissions` frame.

The view also names whether the machine fences a Bot's run, and it names nothing at all before the first greeting. A Computer that has not answered is not a Computer without a fence, so a client that knows nothing says it waits and claims nothing about what a Bot's shell runs as.

## The machine

A Local Computer runs on a machine its owner controls. A Hosted Computer runs either in a Worker managed by a Supervisor (container, Kubernetes Pod, or microVM) or in a process-local sandbox on a host-native Space.

A worker-backed Hosted Computer connects out over the same channel, mounts only the Computer's Workspace root, and listens on no network port. The Worker's isolated runtime is its isolation boundary, so it starts no nested sandbox.

A provider-backed Hosted Computer would run as a machine a provider starts, with four operations: start and stop a machine, show its screen, run a process on it, and read and write its files. That form is not specified yet.

The record names a Computer's kind. A provider-backed Computer would also name its machine, and that reference would only speed up a reconnect; it would never hold durable data.

## The workspace

A Hosted or Local Computer keeps one Workspace. A Hosted Computer keeps it in deployment-managed storage, whether its actions run in the Space process or in a Worker, and a restart of the Space keeps it. A Local Computer keeps it on the machine, and the Space keeps no copy.

On a Hosted or Local Computer, a Workspace holds one directory for each Bot assigned to it. A Bot's actions start in its own directory. The Space or Worker creates the directory when the Bot first works there.

An SSH Computer keeps no Workspace of its own. Its actions run in the remote account's own directories, and the recorded directory is the base for a relative path.

The Space MUST NOT create a Workspace or a Bot directory there, so the Bots on one SSH Computer share the same remote tree. A write the Acting User approved MAY create the file's parent directories.

A Local Computer keeps its Workspace under one root, and the machine's owner can choose another root for it. A Local pairing MAY record no Workspace root; the root its Computer process serves is the one its runs use.

For a process-local Hosted Computer, the Workspace root derives from the Space home and the Computer id. For a worker-backed Hosted Computer, the Supervisor provisions and mounts the Workspace at `/workspace` (a dedicated volume or directory on a single host, or a ReadWriteOnce PVC in Cluster).

In worker-backed deployments, the Space MUST NOT directly touch Worker disks to create, reset, or delete a Workspace. Those operations MUST flow through the Supervisor protocol so Space Pods never mount Worker storage.

A shared Hosted Computer holds one `shared/` directory at its Workspace root. The Space creates it for a process-local Hosted Computer, and a worker-backed one creates it inside the mounted Workspace. A Bot's own directory sits beside it, so `../shared/` names the Workspace root's folder.

A worker-backed Hosted Computer's recorded Workspace identifier is deployment-relative and contains no Space home path.

## Moving a Bot

A move is recorded as an Authority Event. A run fixes the Bot's Computer when it starts, so a run already under way ends on the old Computer, and a run that starts after the move uses the new one.

A move reaches any Computer the Bot's owner owns that serves the access the Bot carries; a Hosted Computer is not special. An exclusive Computer refuses a second Bot until its owner makes it shared.

Working files do not migrate. The old Computer keeps them, and a Hosted or Local Computer gives the Bot a directory of its own inside its Workspace. An SSH Computer creates no directory for the Bot, which starts in the recorded remote directory.

## Credentials and revocation

A Local Computer's token is reserved with its pairing claim and becomes final before the Space publishes the Computer; a crash between the two is reconciled on the next start. Its owner MAY revoke that machine credential; revocation deletes the token and every pairing row that could restore it, so a restart cannot rebuild it.

The revoke closes the machine's channel and serializes with a channel registration, so a handshake racing it either completes before the revoke or cannot publish a link. The Computer record stays, its Bots wait, and a later pairing creates a new Computer.

## Computer Grants

A Computer Grant is an Authority Event pair: `neha.computer.grant.added` and `neha.computer.grant.removed`, each naming one `(Computer, Bot)` pair. The author MUST be the owner of both; the projection keeps the set and refuses a second user on an exclusive Computer.

Deleting a Bot or a Computer removes its Grants. Moving a Bot onto a Computer removes the Grant that became redundant.

A Grant changes no Bot's Home Computer and no channel. Every Local Computer action still crosses the same `HostFrame::Action`, `Read`, `Write`, and `ScreenOpen` frames on channel version 13, so a granted Local Computer needs no image rebuild or protocol upgrade.

The record scopes access to a Computer. `BotUpdated` carries the Computer it changes and the projection keeps `BotView::computer_access` per Computer. `RunAccess` carries one entry per Computer the Run MAY use, and `ActionStarted` names the Computer it really ran on.

A record written before these fields existed replays onto the Run's one Computer, so old Runs keep their meaning.

An Approval rule names the Computer it covers. A rule without one covers the Home Computer only. The matcher compares `(user, Bot, Computer, effect, tool, prefix, script, server)`; an Allow written on the Home Computer can never run on a granted one.

The run engine resolves one target per call and binds lazily: the Home Computer on the first Computer tool, a granted Local Computer only while its channel is up, and a granted SSH Computer when an action names it. A Hosted Grant is refused in this version, so no Worker wakes for a granted target.

A Run that never names a granted Computer pays no wake and no bind. An offline Local Computer is refused before a card is written; a sleeping Hosted Computer wakes only when the first Computer tool needs it.

The same predicate gates the prompt, the tool offer, approval, and dispatch: the Acting User owns the Bot and the Computer and holds the Grant, and the Run is attended and private. Dispatch re-checks it after an approval answers, so a Grant revoked while a card waited cannot run.

Every input from outside the target Computer (an MCP result, an action on another Computer) taints the Run for that target. A tainted Run asks a one-time `cross_computer_pivot` card before it executes or writes on a granted Local or SSH Computer; that card cannot last, cannot be skipped by Minimal prompts, and is never written by Auto review.

## SSH Computers

An SSH Computer is a Computer the Space reaches over SSH and SFTP with no Neha process on the remote host. It declares `sandboxed` false, no Screen, no application control, no folder grants, and no full access, and it reports POSIX paths and a working directory.

**SL1.** An SSH Computer's credential MUST live only as sealed ciphertext in the Space's secret store, one row for each Computer id. It MUST NOT reach an Event, a Bot's context, a log, model-visible text, or any Worker. It MUST NOT appear in a Vault workspace listing, and the Computer context MUST NOT depend on the Vault.

**SL2.** Creating an SSH Computer, or moving it to another host, MUST carry the server's host-key SHA-256 fingerprint. Before the record changes, the Space MUST verify it with a handshake that sends no credential. Every connection MUST compare the fingerprint and fail closed when it changes.

The Space MUST offer a stored credential only under the stored fingerprint. It MUST NOT send a password or a private key before it confirms the fingerprint, so a first probe completes the handshake and asks the offered sign-in methods with `none`.

**SL3.** When `allow_private_endpoints` is false, the Space MUST resolve the domain before it opens a TCP connection. It MUST keep only public addresses and the private addresses the Operator allowlisted, and it MUST connect only to an address it checked, so a later name answer cannot rebind to another address.

When the Deployment delegates tenant egress to an HTTP(S) proxy, an SSH Computer is unreachable and the Space MUST refuse the connection. An SSH connection is raw TCP and cannot use that proxy, so dialing directly would bypass the filter the Operator relies on.

A private-endpoint setting does not lift this rule: permission to reach a private address is not permission to bypass the proxy.

**SL4.** A read-only SSH Computer MUST refuse `shell`, `write_file`, `run_skill_script`, and a `transfer_file` write before dispatch. By default, each of those tool actions MUST ask with `ssh_action`. A `transfer_file` asks its one-time cross-Computer card instead.

An Always allow MUST bind its Approval rule to that `(Bot, Acting User, Computer)`. A rule that names another Computer, or none, MUST NOT cover an SSH Computer. Minimal prompts and Auto review MUST NOT skip the card.

A relative path on a granted SSH Computer resolves against that Computer's recorded directory. The card, the Approval rule it writes, and the action that runs MUST name the same path. A relative path that leaves that directory, or that has no base directory, MUST NOT match an Allow rule and MUST NOT become one.

**SL5.** An SSH action MUST NOT open a Compute session or incur Hosted Compute.

**SL6.** The runtime MUST NOT inject `NEHA_BOT_TOKEN`, a Vault environment variable, or a key file into an SSH action. A prompt for a Run whose Home Computer is an SSH Computer MUST NOT name a `neha` command.

**SL7.** A Space MUST NOT pre-connect at start. An action dials on demand, and a connection idle for five minutes closes. Deleting the Computer, changing its credential or connection settings, or a member leaving MUST close the connection at once.

Such a change MUST also stop a Run that still holds the earlier settings. Deletion and a member leaving MUST drop the credential.

An SSH action runs without a PTY. A working directory prefix is `cd -- … &&`, a script arrives over stdin with no temporary file on the host, and file bytes cross over SFTP with the Local file tools' limits.

The Space bounds what it reads while it reads it, so a host that keeps sending ends the action. A connection that ends mid-action MUST record the action as `unknown` and MUST NOT replay it.

A User who does not own an SSH Computer reads its kind and its state. The User MUST NOT read its host, account, fingerprint, or why it is unreachable.

An error text a host sends MUST NOT reach a result. The Space names the failure by its status code.

## Isolation

A Computer is the unit of isolation.

Bots assigned to one Computer share its files and logins. On a Local Computer they also share its processes. The Space does not isolate their files from each other.

A process-local Hosted Computer gives each run's shell its own process namespace. In a worker-backed Hosted Computer the Worker's isolated runtime is the boundary, so every shell shares that runtime's process namespace.

On a Local Computer with granted folders, a Bot reads its own directory inside the Computer's Workspace, the granted folders, a selected toolchain, and the system's runtime environment. The machine user's home is not readable. The file tools check every read and write path; the platform sandbox enforces the same reach for the shell.

Two path sets stay apart. `system_hidden` is the Computer's own configuration, which Neha creates and probes. `protected_paths` is a fixed set of user-sensitive places, such as `~/.ssh`, cloud credential stores, keyrings, and browser profiles.

A protected path is refused by the file tools and by the sandbox even inside a granted folder. It is never created, never receives a probe marker or an access-control entry, and no approval card MAY grant one.

`toolchain_read_roots` is a selected set of pure runtime directories (`~/.rustup/toolchains`, `~/.cargo/bin`, version-manager installs, `~/.local/bin`, and the like). Each is read-only and names the installed runtime, never a mixed-use parent, so `~/.cargo/credentials.toml`, `~/.npmrc`, and `~/.pypirc` stay outside it.

A folder grant records one level: read-write or read-only. A read-write grant is a write root and is readable; a read-only grant is readable and is never a write root. A run pins the levels it started with, like the grants themselves, and a lasting answer to a read request records a read-only grant.

A granted Local Computer's greeting reports its read allowlist: the Workspace root, the toolchain roots, the system roots, and the paths it refuses. It also names the machine user's home, which the allowlist excludes: a read there asks, and no lasting grant can cover the home.

The Space asks before a file tool reads outside that list, and refuses a reported protected path without a card.

It also states whether the machine's file system folds ASCII case, so the Space compares a grant or a protected store under the spelling the machine itself uses.

A Computer that reports no allowlist, or a full-access Bot, asks nothing for a read.

An allowed-once read reaches its action as a read root and never as a write root. A lasting answer records a read-only grant for the action's directory, so a later run reads it without asking.

A reported hidden, denied, or protected path is refused with the file tools' own sentence, `the path is hidden from this Computer`. A read the Space refuses then fails the same way the daemon would refuse it, and no card can allow it.

A standing grant, the run's directory, or the run's working directory that contains a protected path is refused when the access decision opens it. An inherited platform capability would otherwise reach `~/.ssh`, a cloud credential, or a browser profile through the parent, and no card MAY offer it.

A one-off read or write root MAY name such a folder: it is never a shell mount or a lasting capability, and the file tools still refuse the protected child. The Space offers only one action for such a folder, never a lasting answer.

On Linux the shell starts in a minimal root file system. The system directories are mounted read-only, and `/dev`, `/proc`, a fresh `/tmp`, and `/dev/shm` are the sandbox's own.

Only the Bot's folder, read-write grants, and the run's directory are writable; read-only grants and the toolchain are mounted read-only. Every other path is remounted read-only after the mounts, including the sandbox's own root.

A private IPC namespace and a fresh session keep System V shared memory, POSIX message queues, and the machine's controlling terminal out of the sandbox.

The machine user's home, `/run`, and `/run/user/$UID` are not in the sandbox's namespace. The session bus, Docker and Podman sockets, keyrings, and unshared files are therefore absent rather than merely denied.

On macOS, a granted shell uses a Seatbelt filesystem policy. The policy denies reads of the machine user's home, AppleEvent sending, the login keychain, and the shared launchd and X11 sockets.

It then allows the toolchain and the read-only grants to be read, allows the Bot's folder, the run directory, and the read-write grants, and permits a private temporary directory.

Last, it denies the hidden and protected paths for reading and writing, so they stay out of reach even inside a grant. The process rules deny reading another process's information and signalling processes outside the sandbox.

Seatbelt authorizes paths. If a directory moves after the shell starts, a replacement at its original path can receive the same access.

Before connecting, the macOS daemon MUST verify its policy permits a Bot folder write, blocks an outside write, blocks a configuration read, and blocks a read of the machine user's home and of a protected path.

The same probe MUST permit a toolchain read, and it MUST write markers only under the Computer's own configuration roots, never into a protected path. A failed probe MUST stop the daemon.

Linux's fenced PID namespace and Windows' assigned Job Object contain a command's descendants. On macOS the daemon ends the shell's process group and tracks observed descendants by PID and start time. A descendant can survive if it leaves the group and its parent exits before the daemon observes it.

On Windows, a granted Local Computer's shell runs under a read-and-write restricted token at Low integrity. The fence requires PowerShell 7 (`pwsh`).

Windows PowerShell 5.1 cannot read its policy registry keys under the read-restricted token, so the startup probe fails closed rather than running it unfenced. The token's restricting SIDs are the logon SID, Everyone, Users, and one capability SID per folder the Bot MAY reach.

Each standing read-only grant derives its own capability SID, and the token carries only the SIDs of the grants the action's current list still names. A restart or an offline revocation therefore builds a token that cannot read the revoked folder, even when an earlier run left its ACE behind.

The previous Experimental build wrote a read ACE under the Workspace capability SID, which every token still carries for the Bot folder.

Revoking such a grant on the upgraded Computer removes both ACEs, but only after at least one Local Action has reached that Computer on the upgraded build while the grant was still current. A grant changes only the Space record and sends no frame.

With no such Action, only an `icacls` removal clears the ACE. Removal is best-effort over the grant's root and the entries the fence scanned (10,000 entries, depth 8). A folder already revoked while the old daemon was offline needs the same grant, one Local Action, and revoke sequence, or an `icacls` removal.

The restricting check applies to reads as well as writes. The machine user's profile is therefore unreadable even though the daemon user owns it, while system directories and Program Files stay readable through the Users ACE they already carry.

The shell's application data is redirected into a directory inside the Bot folder. A program that keeps its settings in `%APPDATA%` still works without reaching the real profile.

A read-write root grants the capability read, write, and delete rights, denies ambient child deletion, and carries a Low no-write-up label. A standing read-only grant adds one inheritable read ACE for that grant's own capability SID and changes no label.

Other request roots, including a one-off working directory, receive a command-specific SID. Command cleanup removes its ACL additions and restores the original mandatory label, and a revoked read-only grant loses its read ACE on the next authoritative snapshot.

A one-off read root serves the file tools for the action that asked, and is never a shell mount or a standing capability. Only a standing read-only grant widens the shell: on Windows it is one read ACE for the grant's capability SID, and on Linux it is a read-only bind.

The file tools enforce hidden, denied, and protected paths with daemon path checks. The restricted token is the shell's read boundary, and the Low read label on the Computer's own configuration roots is a second layer for them; the daemon never writes an access-control entry into a user-sensitive directory.

This Windows fence is **Experimental**. It bounds what the shell reads inside `%USERPROFILE%` and what it writes, and it never recursively rewrites the access-control lists of the rest of a user directory.

It does not isolate resources a program reaches through profile-public directories or through DPAPI and Credential Manager: those remain readable to the machine user's own programs.

An AppContainer-based fence, under which the profile is an explicit boundary rather than a side effect of the token, belongs to the milestone that makes Windows a Tier 1 Computer; until then the Windows build states this limit.

Those directories grant the capability write and delete rights, deny ambient child deletion, and carry a Low no-write-up label. The token's default DACL carries the capability so its anonymous pipes pass the restricted access check.

ACL reads and writes use verified non-reparse handles, and each write root is scanned for hard links, reparse points, special files, and trees beyond the managed limits.

An inheritable ACE reaches only entries created after it is written. Each command therefore applies the write capability ACE and Low label to the entries an opened write root already held. It applies a read ACE to the entries of a toolchain or standing read-only grant, within the shared scan entry and depth limits.

Exceeding that budget MUST fail the command or the grant closed. A one-off root's snapshots, including its existing entries, join the command cleanup and are restored in reverse order when the command ends; a file created inside the root during the command is not part of the snapshot.

A standing write grant leaves the capability ACE and Low label on its existing entries permanently. Revoking the grant does not remove them from those entries; this is the recorded **Experimental** deviation from the plan rule that the fence does not persist recursive rewrites. A standing read-only grant's entries lose the read ACE when the grant is revoked.

Windows machine file tools open the volume root with `FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT`, then open children relative to verified handles with `NtCreateFile`. Directory listing uses `NtQueryDirectoryFile` on the opened handle. Existing path prefixes, including 8.3 aliases, resolve through handles before write-root selection.

Hidden, denied, and protected paths are compared by the opened handle's final path, and reparse points and hard links are refused.

Windows and macOS comparisons fold ASCII case and require a component boundary: NTFS and APFS name one directory under either spelling. Before labeling an external tree Low, the daemon checks the root and its descendants for ambient write grants to Everyone, Authenticated Users or the logon SID. ACL or token setup failure restores the changed descriptors in reverse order.

The Space attaches the current owner grant set to every Local action separately from the run's pinned access: the daemon tells a standing grant from a one-off answer, so only the former becomes a shell mount or a lasting capability.

On Windows it also compares successive snapshots and attempts to remove a revoked Bot's allow ACE. An absent snapshot carries no revocation.

The daemon starts the shell with `CreateProcessAsUserW`, `CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT`, and anonymous pipes, without `CREATE_NO_WINDOW`. An extended startup attribute list limits inheritance to the three pipe handles.

It assigns the child to a kill-on-close Job and publishes cancellation before resuming the primary thread. A failed token, ACL, process, assignment, or resume step ends the suspended child and fails the action; it never starts an unrestricted shell.

On a Hosted Computer in the Space process, a Bot's shell runs in a sandbox that starts from an empty root. The sandbox mounts the Space machine's system directories read-only, and the Bot's directory at `/workspace` is the one place where files persist.

On a Hosted Computer in a Worker, the shell runs in that Worker's isolated runtime. The Worker starts no nested sandbox; the isolated runtime is the fence.

In a Cluster deployment, core services run in `neha-system` and Workers run in a separate `neha-workers` namespace. The Kubernetes Supervisor holds a namespace-scoped `Role` restricted to `configmaps`, `pods`, `persistentvolumeclaims`, `secrets`, and `jobs` in `neha-workers`.

Untrusted multi-User Cluster deployments MUST isolate Worker Pods with a sandboxed `RuntimeClass` (such as Kata Containers or gVisor). Each Worker Pod runs as non-root UID 10001 with a read-only root filesystem and a tmpfs `/tmp`.

A default-deny `NetworkPolicy` in `neha-workers` MUST permit only cluster DNS, internal `neha-gateway`, and (when egress is `auto` or `open`) public internet destinations. It MUST block RFC 1918 private ranges, CGNAT (`100.64.0.0/10`), IPv4/IPv6 link-local and ULA ranges (`169.254.0.0/16`, `fc00::/7`, `fe80::/10`), and cloud metadata (`169.254.169.254`, `fd00:ec2::254/128`).

A Docker Standalone deployment's `auto` egress mode MUST enforce the same allow/drop set inside the Worker's own network namespace before its daemon starts. It MUST permit loopback, established flows, Docker's embedded DNS, and the Space origin. It MUST drop IPv4/IPv6 link-local and metadata addresses, the container's default gateway, and RFC 1918, CGNAT, and ULA ranges.

The guard MUST fail closed: a Worker that cannot install its policy MUST NOT start serving. The Supervisor MUST bound the rule installation so a hung ruleset exits the Worker instead of leaving it running without a daemon.

A Worker image MUST carry the `org.neha.egress-guard` build marker. The Supervisor MUST refuse to create or start an `auto` Worker from an image without it, because an older image would ignore the guard request. The `open` mode deliberately installs no such guard; the Operator is warned at startup.

The Computer's Workspace is the only persistent writable mount, and each Bot starts in its own directory there.

A process-local sandbox has its own process list, `/dev`, `/proc`, a fresh `/tmp`, and `/dev/shm`, and it ends with the Space process. A Worker has its own `/tmp` tmpfs and ends with the Worker process. Neither mounts the Space's Record, Vault, File store, or another Computer's Workspace.

The process-local sandbox shares the machine's network, so the Bot's shell reaches the Space's loopback for `neha file get` and `neha chat send --file`. A Worker reaches the Space over the deployment's private network or local bridge and presents the Space's authority.

The file tools stay in the Workspace, and the other writable place is the Worker's own `/tmp` tmpfs. The Worker listens on no port.

A machine that cannot start its sandbox does not serve as a process-local Computer. A Worker uses its isolated runtime as the sandbox.

The Windows daemon probes its restricted token and write fence before serving; a failed write fence refuses service. `NEHA_ALLOW_UNSANDBOXED_COMPUTERS` remains a compatibility switch for older Windows binaries that truthfully report `sandbox: false`.

The Windows configuration directory and its existing children carry a Medium `NO_READ_UP | NO_WRITE_UP` mandatory label, without following reparse points. The daemon probes a pre-existing marked file and a readable control with the Low-integrity shell.

If Windows refuses that label or the probe still reads it, the write fence remains active and the daemon reports read hiding as unavailable. It does not claim the stronger boundary.

A Local Computer's configuration directory is hidden from a Bot with granted folders. It holds the saved pairing and the machine token, at `~/.config/neha` by default, and the file tools and the shell cannot reach it.

On a Local Computer with full access, the shell starts no sandbox, and the file tools apply no hidden path and no write fence. The Bot then reaches the configuration directory as the machine user does.

A record that widened a Bot to full access before the owner's answer was versioned replays as granted. The owner turns full access on again with an explicit answer.

On a Local Computer, a run MAY name another existing directory as its working directory. That directory is a file-tool write root for that run alone. The shell can write there when the directory passes the platform fence checks.

On a POSIX Computer, a grant and a run's working directory keep every component name exactly: `logs` and `logs ` are different folders.

The target Computer declares its path style. The Space and the CLI normalize and compare paths in that style, not in the Space host's style.

| Path style | Accepted folder form | Comparison |
| --- | --- | --- |
| `posix` | Absolute `/...` paths | Case-sensitive, `/` component boundaries |
| `windows` | Drive-letter absolute paths such as `C:\Users\ada` or `C:\` | ASCII case-insensitive, `\` component boundaries |

Windows normalization folds `/` to `\`, folds repeated separators and `.` components, and uppercases the drive letter. It refuses UNC paths, device paths, drive-relative paths such as `C:foo`, `..`, NUL, and components ending in a space or dot.

A Windows drive root is a valid lexical path but not a granted folder. Grant commands and approval cards MUST exclude it.

An Approval MUST record its target path style and normalized scope when the Card is written. A decision MUST use those recorded values rather than a later Hello declaration. An older Card without a path style can allow its Action once but cannot make a lasting Approval rule or Grant.

An Approval MUST keep its raw normalized scope separate from its reader-safe display text. A decision MUST write the raw scope, never the escaped display text.

A pending Approval belongs to the Computer that created it. After its Bot moves, the Card can allow that Action once but cannot write a lasting Approval rule or Grant to the new Computer.

A Bot move MUST refuse recorded grants that the target Computer's path style cannot read. The refusal names the path-style mismatch and asks the owner to revoke the grants before the move.

On a Local Computer with granted folders, a Bot's directory inside the Workspace is checked before it is served: a hard link, a symlink, and a special file are not accepted. A Bot with full access is served without that check.

A Local Computer's owner grants what a Bot on it can reach. [product.md](product.md) covers the grants.

## Lifecycle

A User's Default Computer is created when the User first needs it, and additional Hosted Computers are created by their owner. Only the owner resets a Hosted Computer. A Local Computer is paired; no command resets it.

Resetting clears every entry inside the Computer's Workspace and keeps the Workspace root. It restores no file and writes no Event. Repeating the same command returns its recorded result instead of clearing again.

`POST /v1/workers/{id}/reset` returns `202 Accepted` with the reset `generation`. An explicit `400` or `409` refusal means this request was not accepted.

A Kubernetes request-budget timeout returns `503` with `Retry-After`; the accepted operation continues in the background.

`GET /v1/workers/{id}/reset` returns one atomic snapshot of the reset `state` and `generation`.

The Space MUST read the generation before it sends the reset request. It MUST accept `complete` or `failed` only from the generation returned by the POST, or from a newer generation when the POST result is unknown. A terminal state from an older generation does not confirm the new reset.

A reset runs only when no Bot on the Computer has a queued, running, or waiting run. No run starts while a reset is in progress.

A process-local Hosted Computer is online while the Space process runs. A worker-backed Hosted Computer is online while its Worker's channel is up.

A worker-backed Hosted Computer is created without consuming compute. Its deployment starts it when a live Run demand, a Hosted Watcher check, a Watch, a Wake, an active managed process session, or an always-on setting needs it. It stops after an idle period with no such work, and Billing drain, channel disconnect, or Worker stop ends active process sessions.

### Billing gates

A Worker start checks [Billing admission](../billing/design.md#admission) first. A refusal starts no Worker and answers the Computer tool with the reason; Runs that only chat keep working. A Worker that reconnects is checked again before it serves.

`WorkerPhase` keeps `Asleep`, `Starting`, and `Awake`; [Billing](../billing/design.md#worker-draining) owns the drain mark, the entrances it refuses, the stop timing, and the Workspace a stop keeps.

`ComputerView` carries an optional `awake_since` and `draining_reason`, and a client reads the awake time from the first.

A Docker Supervisor with `NEHA_WORKER_PULL_MISSING` enabled MUST pull a missing Worker image in the background when a create needs it. An already-running Worker is answered without resolving the image. While the image is being pulled, `POST /v1/workers` MUST answer `503` with `Retry-After: 2` and `code: image_pulling`.

The Space treats `image_pulling` as a wait and shows the download as a screen phase. A pull that fails MUST answer `502` with `code: image_pull_failed` and its failure.

In a Cluster deployment, Kubernetes has no stopped Pod state, so the Kubernetes Supervisor maps the Supervisor HTTP contract onto PVCs, Pods, Secrets, and Jobs:

| Supervisor operation | Kubernetes action | Durability and fencing |
| --- | --- | --- |
| `POST /v1/workers` | Verify `X-Neha-Epoch`; create absent RWO PVC and Worker token Secret, or update observed objects with `resourceVersion` | Records high-water `neha.epoch` on durable resources; no Pod runs |
| `POST /v1/workers/{id}/start` | Verify `X-Neha-Epoch`; create or adopt Worker Pod mounting the PVC | Adopts matching image or recreates on mismatch; blocks during reset |
| `POST /v1/workers/{id}/stop` | Verify `X-Neha-Epoch`; delete Worker Pod | Releases CPU and memory; keeps PVC and durable `neha.epoch` |
| `POST /v1/workers/{id}/reset` | Verify `X-Neha-Epoch` and zero Pod/active Job attachments by PVC reference (including `Terminating`); run cleanup Job | Returns `202` when the reset is accepted, not when the Workspace is empty |
| `GET /v1/workers/{id}/reset` | Verify the Computer owner; return `none`, `running`, `complete`, or `failed` | Read-only; the Space polls this state before it starts the Worker |
| `DELETE /v1/spaces/{id}/workers?keep_data=true` | Verify `X-Neha-Epoch`; delete Space Worker Pods and token Secrets; retain PVCs | Preserves Workspace data until an explicit purge; the Space controls the seven-day retention window |
| `DELETE /v1/workers/{id}` | Verify `X-Neha-Epoch`; delete Worker Pod, PVC, and Secret | Permanently removes one Computer's storage |
| `DELETE /v1/spaces/{id}/workers?keep_data=false` | Verify `X-Neha-Epoch`; delete all Space Worker Pods, PVCs, and Secrets; retain the epoch ConfigMap with `neha.purged=true` | Permanently purges Worker storage while fencing delayed creates |

Omitting `keep_data` MUST behave as `keep_data=true`; only an explicit `false` purges storage, and empty, repeated, or ambiguous values MUST return `400`.

Every mutating Supervisor request in a Cluster deployment MUST carry `X-Neha-Epoch` matching the Space's `fencing_token`. The Supervisor MUST persist the high-water `neha.epoch` on a durable resource that outlives Pod stops (the Per-Worker PVC and per-Space epoch metadata updated with `resourceVersion` concurrency) and MUST reject any lower epoch.

The Kubernetes Supervisor MUST run as one replica. It serializes operations per Space in the process, creates absent resources with create-only semantics, updates observed objects with their `resourceVersion`, and deletes only observed `uid`/`resourceVersion` pairs. A Worker MUST NOT start while the current-generation reset Job has any state other than `Complete`, or while any active reset Job occupies its PVC.

Reset Jobs MUST NOT use a TTL. The PVC annotations `neha.reset-state` and `neha.reset-generation` are the durable reset record; Job state supplements that record.

Each reset Job MUST use the deterministic name `neha-clean-<computer>-g<generation>` and carry the matching `neha.reset-generation` label. A retry of an unknown result MUST reuse that identity and accept an identical existing Job.

A new reset MUST write `running` before it creates its Job. `GET /v1/workers/{id}/reset` MUST only compute state from the PVC and current-generation Job; it MUST NOT write Kubernetes resources.

The epoch-bearing `start` and `reset` paths MUST persist observed terminal or interrupted reset state. A Failed reset MUST remain until an explicit retry deletes it and writes a new `running` record.

Before `keep_data=true` deletes any reset Job, it MUST persist that Job's verified terminal state to the PVC selected by UID and generation. An active or unknown reset MUST persist `failed` because disabling the Space interrupts it.

Complete Jobs and their terminal child Pods MAY be removed lazily by `start` or the next reset. A terminal child Pod owned by a terminal reset Job does not occupy the PVC; an active, terminating, or unowned Pod does.

A purge MUST leave the per-Space epoch ConfigMap as a tombstone with `neha.purged=true`. Create, start, and reset MUST reject a purged Space with `409`.

Each purged Space retains one approximately 1 KB epoch ConfigMap tombstone.

Stop, delete, and repeated purge MUST remain idempotent. A purged Space MUST reject `keep_data=true` with `409`.

The Supervisor MUST apply a request budget to mutating handlers. When the budget expires, it MUST return `503` with `Retry-After` and `request budget exhausted; the operation continues`, and leave the detached operation running until it releases its per-Space lock.

The request budget is not a total operation timeout. Immediately before a Pod or reset Job POST, the Supervisor MUST CAS-write `neha.start-intent` or `neha.reset-intent=<unix>:<generation>` on the PVC; a successful POST MUST clear it.

An intent is resolved only by the deterministic Worker Pod or current-generation reset Job with matching owner, PVC, and generation identity. When that resource is absent, conflicting operations MUST return `503` with `a previous operation is unresolved; retry` and `Retry-After: 5` until `NEHA_SUPERVISOR_INTENT_WINDOW_SECONDS` expires; capacity remains `429` and epoch, purge, and occupancy conflicts remain `409`.

The intent window defaults to 60 seconds: a 50-second apiserver request bound, a 5-second NTP clock margin, and a 5-second preparation budget.

Preparation MUST measure monotonic elapsed time from timestamp capture. If the remaining window cannot cover the apiserver bound plus margin, it MUST renew the timestamp and repeat CAS within bounded retries.

Exhausted retries MUST return `503` with `the operation could not be prepared in time; retry` without issuing the POST.

A POST that lands after the window remains a documented residual risk.

Unix timestamps truncate to whole seconds, so request resolution and periodic cleanup MUST keep an intent unresolved while `age == window` and clear it only when `age > window`.

Startup and periodic reconciliation MUST accept only the canonical `neha-space-epoch-<space_id>` tombstone, list resources while holding the Space lock, and validate all Worker labels plus canonical resource names before deletion. Invalid or foreign objects MUST be preserved with a warning, and DELETE MUST revalidate identity; hard-exit recovery is not unconditional.

The Supervisor MUST bound accepted in-flight operations. When `NEHA_SUPERVISOR_MAX_INFLIGHT` is full, it MUST return `429` with `the Supervisor is at capacity; retry` without spawning another operation.

Shutdown MUST stop accepting new requests, drain accepted operations for at most 25 seconds, and log the number abandoned after that deadline. Operation panics MUST be logged with the operation name and returned as an internal error when a caller is still waiting.

Hosted `public_host` validation MUST match the Docker Supervisor: the deployment domain comes from `NEHA_PUBLIC_HOST` without its port, and the port and Space address MUST contain ASCII digits and letters only. Unicode decimal digits are rejected.

The Worker StorageClass MUST use `volumeBindingMode: WaitForFirstConsumer`. Multi-AZ clusters SHOULD use cross-AZ replicated block storage or per-AZ autoscaling node groups so waking a Worker is not stranded in an exhausted zone.

During Cluster rolling upgrades, a Space MUST accept adjacent `N` and `N-1` Worker channel versions and pass the target worker image tag when asking the Supervisor to start a Worker.

A waiting Run starts when the Worker's channel connects. A User MAY wake or stop a worker-backed Hosted Computer; a Wake holds it awake for ten minutes without work, and the idle period applies after the hold.

A Run already in flight when its Worker stops follows the channel-loss rule: its in-flight Actions are unknown and the Space records the failure. Background processes do not keep a Worker awake beyond the Run that started them.

Deleting a Computer is specified: its owner MAY delete a Hosted Computer that is not the Default Computer and has no Bot.

An SSH Computer MAY be deleted when no Bot lives on it, no Grant names it, and no active Run acts on it. Deletion removes its sealed credential and closes its connection.

The Space asks the Supervisor to delete the Worker (a missing Worker counts as deleted), appends `neha.computer.deleted` authored by the owner, then the projection removes the Computer.

If the append fails after the Worker is deleted, the Record still names the Computer and the Supervisor recreates the Worker when work needs it.

Removing a Bot removes its directory when that removal is implemented; the Computer's Worker and Workspace root stay while another Bot uses them. Saving and restoring a Workspace are not specified.

## Files

A File crosses between a Workspace and the Space only as a copy: a Bot takes bytes into its Workspace and delivers bytes out of it. A copy in a Workspace is working material, and [Space](../space/design.md#storage) holds the File. A Computer that is lost, reset, or destroyed takes no File of a conversation with it.

## Online and offline

A Computer is online while its channel is up. The Space shows it as offline after its channel has been down for longer than a set time.

An SSH Computer has no resident channel: its state is the last connection attempt in this Space process, shown as ready, connected, or unreachable. An action on an unreachable SSH Computer fails and names the reason.

Channel version 12 adds `HostFrame::Cancel` for queued and in-flight cancellation; a Space sends no `Cancel` frame to a version 11 Computer. Both versions carry `path_style`, `supports_cwd`, screen capabilities, and permissions.

A greeting that omits `path_style` or `supports_cwd` uses POSIX paths and derives working-directory support from its grant capability. A Computer view projects the last declared access values after the channel disconnects.

A Space accepts its own Worker channel version and, during a Cluster rolling upgrade, the adjacent N-1 version. It refuses other versions.

A process-local Hosted Computer has no channel of its own and is online while the Space runs. A worker-backed Hosted Computer has a channel and is offline while its Worker is stopped or disconnected.

## Tools

A tool of an MCP server never runs on the Computer. A `streamable-http` server runs elsewhere and a `stdio` server on the Space's machine; either reaches a Computer only through a Bot's actions, under the Bot's grants and approvals. [Plugin](../plugin/design.md#where-server-code-runs) states where the process runs.

## The screen

A worker-backed Hosted Computer keeps one screen for each Bot that has one, with a browser on it. The browser's profile is in that Bot's directory inside the Workspace, so a sign-in survives a run and a restart. A Local Computer has one screen, the machine's.

The Computer greeting reports `supports_screen`, optional `supports_local_viewing`, optional `supports_local_control`, optional `supports_app_control`, and a `permissions` list of `{kind, state}` observations.

When the screen capability is absent, only a worker-backed Hosted Computer defaults to a screen. Missing permissions default to an empty list.

`supports_app_control` defaults to false. The screen and application-control capabilities are independent.

The Space projects the current connection's observations as `ComputerView.screen`, `ComputerView.app_control`, and `permissions`. A `query_permissions` frame requests a complete `permissions` frame to replace the observations on that connection. Disconnecting clears them.

A client that advertises `computer_changes` receives `computer_changed` with the Computer ID when its channel connects, disconnects, reports different permissions, or gains or loses a Local viewer. Only a client authorized to read that Computer directly or through a Bot receives the notice. Open panels reload their views through the same authorized queries.

An asleep Worker offers a Screen so that watching can wake it.

A Local daemon probes the configured X11 display on Linux. On Windows and macOS, it checks that the primary display yields a nonblack picture.

Windows requires an active session and the default input desktop. macOS checks Screen Recording access without prompting and requires an unlocked console session.

The Space admits a Local watch only when the active channel explicitly declares both `supports_screen` and `supports_local_viewing` and the watching account owns both the Computer and the Bot. An omitted `supports_local_viewing` defaults to false, including on v11 daemons that can take a screenshot.

Each viewer uses the authenticated screen WebSocket relay. A Local viewer session runs its RFB 3.8 server in memory in the daemon. It negotiates None security inside the authenticated channel and opens no TCP listener.

The desktop shell reads its own Local daemon's [structured diagnostics](../../eng/diagnostics.md#event-catalog) on stderr. An acknowledged channel is online.

Each connected viewer bridge counts until it ends. The daemon reports the number of live viewers and whether it routes remote input. Channel loss or process exit clears the menu state.

The viewer negotiates Raw or JPEG (encoding 21). The daemon requests bounded pictures over private pipes while a viewer needs them. Ending the watch cancels its capture, including a stalled native display request.

A capture failure or an all-black frame ends the watch as unavailable. A physical lock or display power change depends on what the X server exposes.

The Local RFB stream always discards key, pointer and clipboard messages. The Space accepts a claim on the screen WebSocket only when the live channel also declares `supports_local_control`. Missing declarations default to false.

The daemon declares control when capture, coordinate mapping, input injection and target ownership checks are available. macOS additionally requires Accessibility permission.

The Computer checks the owner of the pointer target or keyboard focus before injecting each event. A protected Neha process tree or unverified target refuses the event.

The daemon releases a session’s held keys and buttons on release, disconnect or expiry. Pending releases block Local input and application actions while the daemon verifies the target.

When an X11 recipient disappears, the daemon reads the server’s button mask. A raised button settles its pending release. A button still down needs a release on the machine.

X11 checks `_NET_WM_PID` and probes idle pointer and keyboard routes under a server grab before XTest injection.

A pressed button can activate the receiver’s implicit or passive grab. Drag motion and release use the original receiver’s window and PID and also verify the window under the pointer. Core X11 cannot identify a different client that acquires the grab during a drag.

The owner’s Computer view includes the current connection’s `screen_viewers` count. The desktop app checks the current Computer ID against its desktop and CLI pairings for the requesting Space origin. A match shows its own Screen status without connecting a viewer or loading noVNC.

The Local daemon bounds screen discovery and application driver readiness independently before opening its channel. A failed screen probe sets `supports_screen` false.

A missing or unready native driver sets `supports_app_control` false. Neither result changes the other.

A newly granted operating-system permission takes effect only after the Local Computer reconnects and negotiates a new greeting. A permission refresh alone MUST NOT be treated as a new `supports_app_control` declaration.

A screen's picture and its input take separate paths. The Computer serves the picture as a frame stream that accepts no input, so a client cannot move the pointer through it. A viewer's keyboard and mouse arrive separately, and the Computer injects them only while that viewer's User holds control.

The Space relays a screen to its clients: one connection for each client watching it, and no interpretation of the frame stream in between.

Watching a screen and taking control of it are separate grants.

Taking control gives the keyboard and mouse to the User and pauses every Bot on that screen. Each Bot's other work continues. One User holds a screen at a time, and only that account's input is injected.

While the User holds a Hosted Computer's Screen, that Bot's next Computer Action does not run: the Run ends standing aside and records no start for the Action. The resume starts the same Step from the Record, so the Bot observes the Screen again before it acts.

Control belongs to the User, not to the client that asked for it. A client that reconnects resumes control, and the Screen returns to its Bots once no client has watched it for a while.

A held Screen keeps its Worker up. While control is held, including the reconnect grace, the Space counts the Screen as Worker demand.

The Computer's idle reaper keeps the Hosted Computer the User will come back to. The release or the end of the grace ends the hold, and normal idle reaping resumes.

A grace whose end the record refuses is retried with a capped wait until the record takes it, so a store that recovers still frees the screen. The record holds one end and resumes each waiting run once.

Control is live state: the Space holds it while it runs, carries it across a client reconnect, and returns every screen to its Bots when it restarts.

Every change of a screen's control, and every wait or resume the change records, is one step under that screen's guard: one wait records one resume, and the Computer hears only the hold the record holds. A client that reconnects takes its account's waiting control back under the same guard, and a grace that already ended grants nothing.

The record takes a control change before the Space applies it: a change the record refused changes nothing, and a retry records one transition.

A screenshot records the change in force when it started: a result that lands after a later change is no fresher than the picture it took.

Local control shares one generation across all Bots on the Computer. After handoff, a successful fresh application snapshot lets a Local run act on updated refs.

A screen's control generation counts its control transitions: each claim, release, expiry, and move. The Space states it with every control notice, and a reconnection restates it for every screen a User holds.

A screen-input action names the generation its reply was decided from. The Space checks it under the screen's guard before dispatch, and the Computer refuses one the screen moved past.

A resume moves no generation: the control transition that freed the screen already counted it, so the Space and its Computer judge an action by the same number.

A session's held keys and buttons belong to it: ending or replacing its control puts up only what it held, and another viewer's departure changes nothing. A key or button the channel cannot deliver ends that input session.

A Bot asks for control with a Control request. A controllable Local Computer offers the request in the owner's Chat. The User takes control or declines, and the Bot continues either way.

The record keeps each change of control as `neha.computer.control` (a move of the Bot away from its screen ends the control with the action `moved`), each wait of a run as `neha.run.waiting`, and the end of a wait as `neha.run.resumed`.

### Local application control

A Local Computer MAY offer the `App*` action family through the native `agent-desktop` CLI. The daemon MUST execute only version 1.4.0 from `<config_directory>/agent-desktop/1.4.0/`. The installer MUST verify the selected archive against the pinned SHA-256 manifest before it installs the executable.

The installer MUST keep each helper beside the executable. The Apache-2.0 distribution uses neither FFI archives nor the crates.io `agent-desktop` 0.1.3 package. [Distribution](../../eng/agent-desktop/README.md) owns the source URLs and hashes.

The desktop shell supplies `<Electron userData>/computer` as this configuration directory. Enabling its Local Computer starts a background check alongside pairing and connection. A verified installation requires no download.

After replacing a missing or damaged installation, the shell reconnects a running daemon to refresh its greeting. The native Settings menu shows the installation state and offers a retry on failure.

Every desktop-managed daemon checks the saved pairing it loaded against the Local Space address supplied by the shell. A pairing that changed to a different Space before startup or restart MUST prevent the daemon from connecting.

The Local application tool family is `app_windows`, `app_snapshot`, `app_click`, `app_type`, `app_set_value`, and `app_scroll`. The Space MUST offer that family only when the acting User owns the Local Computer and the live connection declares `supports_app_control: true`. A pixel screen is not required.

The permission list MUST contain exactly one `accessibility` or `atspi` entry whose state is `granted`. An empty relevant permission list MUST NOT enable these tools.

A Hosted Computer MUST NOT offer or dispatch these tools. The Local Computer MUST NOT offer `app_key` or dispatch `AppKey` through this driver.

Version 1.4.0 accepts `press <COMBO> --window-id <ID>` and resolves the current owner during the invocation. It cannot take a qualified snapshot ref or the expected process instance. An ID reused between Neha's ownership check and delivery could target another process, including Neha itself.

The first App* action for a Bot, Acting User, and Local Computer MUST ask with approval reason `first_app_control`. An Allow answer MUST cover the rest of that Run.

An Always allow answer MUST create Allow rules only for the six App* tools, scoped to the same Bot, Acting User, and Local Computer. Those Approval rules MUST NOT authorize shell commands or any other tool.

The daemon MUST run the driver as an ordinary-integrity child process. On macOS it MUST use the Accessibility state reported by the driver.

TCC attribution to a responsible process is operating-system state; the daemon MUST NOT infer a grant from its parent, its bundle identity, or an earlier process. A launch whose responsible process has not been checked remains unverified.

The daemon MUST bind each qualified accessibility ref to the current channel, the Bot's latest snapshot id (its generation), and the refmap entry's window id, PID, and process instance. Before it accepts a snapshot, it MUST compare those values with the operating system's window inventory.

Before each input action, it MUST read that inventory again and require the same window id, PID, and process instance. A new snapshot attempt replaces the Bot's previous snapshot; a failed attempt leaves no usable snapshot.

Dropping the channel invalidates every snapshot. A missing, duplicate, changed, inaccessible, or unverifiable target MUST fail closed and require a fresh snapshot.

Window enumeration MUST exclude the daemon process, the desktop process named by `NEHA_DESKTOP_PID`, processes whose names start with `neha` or `electron`, and their descendants. This includes driver and helper children.

A window whose ancestry cannot be verified MUST be refused. Local application control provides no live viewing and no control handoff.

No platform is verified until the real-machine checks in the [Computer guide](../../docs/computer.md#local-application-control) pass. Those checks cover Windows UIA, macOS AX with both signed-app and Terminal responsible processes, Linux AT-SPI2, unfocused background operation, self-target refusal, permission denial, stale refs after process replacement, owner-only dispatch, and Hosted refusal.

A screen's actions and its picture share the Computer's control connection only as commands; the picture never travels on it.

## Permissions

[Product](product.md#permissions) states which Computer reports permissions. Each permission names its kind and one state: granted, denied, or unknown.

| Platform | Permission kinds |
| --- | --- |
| macOS | `accessibility`, `screen_recording` |
| Linux | `atspi`, `portal_screencast` |
| Windows | `accessibility` |

On Windows, the daemon emits an `accessibility` entry only for a ready, granted UIA backend; otherwise the list stays empty. Other platforms report `unknown` when they cannot observe a state.

A Computer whose screen actions require no operating-system permission reports an empty list. An `unknown` state means the Computer could not observe the permission, or has not answered yet, and it is never a report of denial.

Before the first report the Space knows no permission, and its view carries none.

A permission state is the Computer's own report; the Space judges no permission. A Computer names no permission kind its platform does not have.
## Credentials

Neha removes a credential from the Vault out of everything a Bot sends back.

On a Local Computer, a Bot uses the machine's own logins.

## Gaps

- Purged-Space epoch ConfigMap tombstones are retained.
- Safe reclamation requires the Supervisor to verify the PostgreSQL `space_leases.fencing_token` high-water mark and prove that no delayed old-epoch request can arrive.
- Deleting a tombstone only from Kubernetes can admit a stale Worker create after a purge.
- The SSH client library compares the host key on the first key exchange of a connection only. The Space closes a connection before the library's time-based re-key, and a server that re-keys a live connection is not compared again.
- A read-only SSH Computer is an application restriction. The Space refuses its execution and write actions, and nothing on the host enforces it.
- An SSH Computer is unavailable while the Deployment delegates tenant egress to an HTTP proxy, because an SSH connection cannot use one.
