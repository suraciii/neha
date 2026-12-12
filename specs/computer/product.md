# Computer

## Authority

Owned by computer. A Computer depends on [Space](../space/product.md) to be reached and on [Bot](../bot/product.md) for who lives on it; a worker-backed one depends on [Billing](../billing/product.md) for its rate and admission.

## Laws

1. A new Bot starts on its owner's Default Computer, unless its owner creates it on another Computer.
2. A Local Computer runs Neha and connects out to the Space.
3. An SSH Computer runs no Neha; the Space reaches it over SSH under the owner's approval rules.
4. A Bot does what its Computer can do.
5. Where Neha cannot set up an isolated environment, a Space has no Hosted Computer.
6. A worker-backed Hosted Computer MAY be asleep, and a Computer tool, Hosted Watcher check, Watch, or Wake wakes it.
7. A worker-backed Hosted Computer runs only while [Billing](../billing/product.md#admission) admits its Hosted Compute.
8. Every Bot has exactly one Home Computer. An action that names no Computer runs there, and so does every Watcher.
9. A Computer Grant applies only in the Computer owner's own private Chat, during a Run that owner started.
10. Revoking a Computer Grant takes effect at the next admission check; an approval that is already waiting no longer runs.
11. An exclusive Computer is used by one Bot counted across its Home Bots and its granted Bots.

## Kinds

| Kind | Who provides it | What it has |
| --- | --- | --- |
| Local | The User, on a machine they control | The machine's own files, logins, and software |
| SSH | The User, on a host they hold an account on | The account's own files, logins, and software, reached over SSH |
| Hosted | Neha, on the deployment's infrastructure | An isolated environment Neha sets up, with files of its own, a terminal, and a browser |

A User owns each Hosted Computer they create or receive. The Default Computer is the Hosted Computer every User receives by default: it needs no creation step, it is shared and cannot become exclusive, and the browser client offers no reset or sharing step for it.

On a worker-backed Space, the owner sees the Default Computer in the Computers list and MAY wake or stop it there.

On a worker-backed deployment, a Hosted Computer runs in a Worker: it has a Screen, and its Worker starts and stops. A Hosted Computer the Space runs in its own process has no Screen.

A Bot's loop and Record live in its Space; its Actions run on its Computer.

## Keeping files

A Computer keeps one Workspace. A Hosted Computer keeps its Workspace in the deployment's storage, and a restart of the Space keeps it.

Each Bot works in its own directory inside its Computer's Workspace. A Bot on a Hosted Computer starts in that directory; the sandbox mounts the whole Computer Workspace, so Bots on the same Hosted Computer can read and write each other's files.

A shared Hosted Computer keeps one `shared/` folder at its Workspace root. A Bot MAY put intermediate files there for other Bots on the same Computer, and its prompt names the folder.

Resetting a Hosted Computer clears every Bot's directory in its Workspace: every file and folder inside it is deleted, and the Workspace root stays.

Only the Computer's owner resets it.

A Local Computer keeps its Workspace on the machine, and the Space keeps no copy. Each Bot works in its own directory there, as it does on a Hosted Computer.

## Assigning a Computer

A Bot's details panel shows its Computer. A new Bot starts on its owner's Default Computer unless its owner names another Computer they own.

A User owns the Hosted Computers they create or receive. They can create a Hosted Computer that is shared or exclusive:

| Sharing | Who MAY use it |
| --- | --- |
| Shared | Any of the owner's Bots |
| Exclusive | One Bot, counted across Home and granted use; another Bot MAY use it only after the owner makes it shared |

The owner creates a Bot on a Computer they own, and can move a Bot between their Computers. Moving works between Hosted, Local, and SSH Computers in any direction. [Bot](../bot/product.md#moving-a-bot) covers what the Bot takes with it and what stays on the old Computer.

A Bot that carries granted folders or full access MUST revoke them before it moves to an SSH Computer, which serves neither.

Several Bots can be assigned to one shared Computer, and share its files and logins. On a Local Computer they also share the machine's processes. The Computer Workspace is shared either way.

## Using a Bot on another Computer

A Computer's owner MAY give one of their own Bots a **Computer Grant**, so that Bot MAY run actions on that Computer in addition to its Home Computer. A Grant changes no Bot's Home Computer: the Bot still lives there, keeps its Watchers there, and still starts there.

A Grant applies only while all of these hold:

1. the Bot belongs to the Acting User;
2. the Computer belongs to the Acting User;
3. a Grant names that `(Computer, Bot)` pair;
4. the Conversation is that User's own 1:1 Chat, not a Group or Board Task;
5. the Run came from that User, not from an Automation or a Subagent.

A Run MAY reach a granted Computer only when its Action names that Computer. A granted Computer never blocks a Message and is never woken because a Run started.

A Grant names a Local Computer or an SSH Computer in this version; granting a Hosted Computer is refused with that explanation, so no Worker is woken for a granted target. A granted Local Computer that is offline answers with a readable error before any approval card.

Each Computer carries its own Approval rules, and its own folder grants, full access, and screen generation where it offers them. A lasting Allow on the Home Computer never covers a granted Computer, and a record written before Grants existed covers the Home Computer only.

A Run that read from outside a granted Local or SSH Computer (an MCP result, an Action on another Computer) MUST ask once before it executes or writes there. The actions are `shell`, `write_file`, `run_skill_script`, or a file written by `transfer_file`.

That card cannot be skipped by Minimal prompts or Auto review and never writes a lasting rule. Reads and commands on the target Computer itself do not taint the Run.

`transfer_file` copies one file between two Computers after checking read access at the source and write access at the destination. It accepts no file larger than 16 MiB.

The copy asks once for the cross-Computer move. A refusal at either end writes nothing.

Revoking a Grant stops the next Action that names the Computer; it leaves the Bot's Home Computer, memory, and Chats untouched.

A process-local Hosted Computer gives each Run's shell its own process namespace. A worker-backed one runs its shells in its Worker, so they share that container's process namespace. The Bots on one Computer are not isolated from each other.

## Adding a Local Computer

A User adds a Local Computer they control. A signed-in client makes that machine available, and the Space pairs it with that User; [Identity](../identity/product.md#devices) covers the code.

A Local Computer MAY run on the machine that runs the Space or on another machine that can reach the Space. It connects out to the Space and listens on no network port.

A machine MAY serve several Spaces as a Local Computer. Each Space then has a Computer of its own on that machine, with its own pairing and Workspace. Each Computer's owner grants its access as for any other Local Computer.

The Computer belongs to the User the pairing names; that owner sees it among their Local Computers and can assign their Bots to it, and other Users do not see it.

The machine serves the Space while it runs; after a stop, the User starts it again.

A paired Computer connects out to the Space and shows as online or offline. A worker-backed Hosted Computer also shows as online or offline; it is offline while its Worker is asleep.

A Computer that has not greeted yet names no access and no fence: the pairing answer and every later listing agree on that.

A Computer that is offline keeps its Bots and their memory, and its Bots work again when it comes back.

A Message starts its Model turn without waiting for the Computer assigned to it. A Computer tool that needs an offline Local Computer answers with that reason before any approval card, and a worker-backed Hosted Computer wakes on its first Computer tool, Hosted Watcher check, Watch, or Wake.

A run that already started keeps the Computer it started on; [design](design.md#moving-a-bot) covers the move, and the Chat shows the offline Computer.

## Adding an SSH Computer

A User adds an SSH Computer for a host they hold an account on. The Computers settings offer the form as an advanced entry, and `neha computer ssh add` creates the same Computer from the CLI.

The form shows the host key's SHA-256 fingerprint first, and it tests the credential only after the User confirms that fingerprint.

An SSH Computer MAY be read-only. A read-only one refuses `shell`, `write_file`, `run_skill_script`, and a `transfer_file` that writes there, and tells the Bot that it is read-only.

A writable SSH Computer asks before each action that executes or writes there. Always allow covers only that Bot, that Acting User, and that Computer. A Watcher on it needs an Allow rule for its command, which [Automations](../bot/product.md#triggers) states.

An SSH Computer has no Screen, no folder grants, and no full access. It MAY be a Bot's Home Computer or a Computer Grant's target.

The default remote directory for relative paths MUST be an absolute path, such as `/srv/app`. An empty one uses the remote login directory.

A Conversation's Files do not reach an SSH Computer, and its Bot cannot send or fetch them with a `neha` command. A Bot MAY copy one file between an SSH Computer and another Computer the Run MAY use with `transfer_file`, up to 16 MiB.

Where the Deployment refuses private endpoints, an SSH Computer MUST name a publicly reachable host or one the Operator allowlisted. A Deployment that delegates tenant egress to an HTTP proxy refuses SSH Computers, because an SSH connection cannot use that proxy. A private host needs a Local Computer on its network instead.

Editing an SSH Computer keeps the stored credential when the new credential is blank. A change of host or port MUST confirm the new host key fingerprint. Deleting the Computer removes its credential.

Saving a new SSH Computer, or moving one to another host, checks the host key before anything is recorded. A host that presents another key is refused, and no credential is sent to it.

A Run that already started stops using the Computer after its owner changes its settings or credential. The Bot says so. A new Message starts again with the new settings.

A User owns at most 20 SSH Computers. A create past that limit changes nothing.

An SSH Computer shows Ready before its first connection and after an idle connection closes, Connected while a connection is open, and Unreachable after an attempt fails. An action on an Unreachable SSH Computer fails and names the reason.

## Worker-backed Hosted Computers

Every User MAY create a worker-backed Hosted Computer, up to the Space's per-User and per-Space quotas. The Space Owner or an Admin sets the quotas; until then the Operator's defaults apply.

Every path that creates a worker-backed Hosted Computer enforces the effective quotas. Every User reads the per-User quota their Computers list shows; only the Space Owner or an Admin changes them.

A Space without Workers MAY record quotas, but it has no worker-backed Hosted Computer for them to govern. A process-local Hosted Computer has no Worker.

A Local Space on a machine with a Docker-compatible engine MAY run its Hosted Computers in local Worker containers through the machine's local Supervisor.

The Worker remains the isolation boundary. The Space MUST NOT mount the machine's files or its own data directory into a Worker, and the Worker MUST reach the Space only through the local bridge.

Enabling the local Supervisor changes where a Hosted Computer's actions run. It does not change how a Local Computer pairs or which ticket a Local Space uses.

The desktop app does not start a local Supervisor; isolated worker-backed Hosted Computers are provided by server deployments (or started explicitly from the CLI with `neha supervisor`).

A Local Space with a local Supervisor is worker-backed in every respect: its Hosted Computers have a Screen, and their Workers start and stop.

The Space Owner or an Admin MAY read every Hosted Computer, including each User's Default Computer. The list shows the owner, the name, the Default Computer mark, the Worker's state, and its Bots. It is read-only: no Local Computer, Chat content, file content, delete, rename, or open.

The Space Owner or an Admin MAY stop any Hosted Computer's Worker, even one with work or a watched Screen. That stop is live-only and records nothing; a Space that keeps worker-backed Hosted Computers awake refuses it.

A Computer Action in flight then fails or becomes unknown, as a lost channel does. A purely textual Run continues; the next Computer tool, Hosted Watcher check, Watch, or Wake starts the Computer again.

A worker-backed Hosted Computer is asleep, starting, or awake. A Computer tool, Hosted Watcher check, Watch, or Wake wakes it; a purely textual Run does not. The owner MAY wake or stop it from the Computers list, and a Wake holds it awake without work for ten minutes.

A worker-backed Hosted Computer with live Run Computer demand, an active managed process session, or a watched Screen cannot sleep. A Run that only chats or waits for an answer holds no demand, so the idle period MAY stop the Worker. A Space that keeps worker-backed Hosted Computers awake refuses Stop and offers none.

A Wake, a Watch that opens a Screen, a Hosted Watcher check, and the first Computer tool that needs a Worker pass [Billing admission](../billing/product.md#admission) before the Worker starts. A refusal states why and starts no Worker.

An `always_on` Hosted Computer yields to Billing like any other: a pause, a spent credit, or a reached Member limit drains it. [Billing](../billing/product.md#draining) owns what a drain refuses and when the Computer stops.

A Computer view states when its Worker woke and, while draining, why it stops.

A Hosted Computer's owner MAY rename it from the Computers list; the Default Computer is not renamed. Choosing a Bot on a worker-backed Hosted Computer opens that Bot's Chat and Screen; with more than one Bot, the chosen chip decides.

A Hosted Computer with no Bot MAY be deleted. On a worker-backed Hosted Computer, deletion removes its Worker and its Workspace; a Hosted Computer with a Bot is not deleted until its owner moves the Bots off it. The Default Computer is never deleted.

## The panel

A Computer declares whether it has a Screen. On a worker-backed Hosted Computer each Bot gets a Screen with its own browser profile. A Hosted Computer the Space runs inside its own process has no Screen.

A Chat offers the Screen panel for a worker-backed Hosted Computer. The panel shows the Screen live, what the Bot is doing, and who holds control.

A Local Computer reports pixel screen capability, application-control readiness, and platform permissions separately in the Computer panel.

Linux reports a pixel screen when its daemon can open the configured X11 display. Windows and macOS report a screen when the daemon can capture the primary display of the unlocked session. On macOS, Watch requires macOS 14 or later and Screen Recording permission.

The User who owns both the Bot and its Local Computer can choose Watch from another device when the Computer offers a Screen. The whole selected display is visible.

Closing the last watch stops capture. The desktop app on the paired machine shows whether the Screen is available or being watched.

The machine user can stop the desktop app's Local Computer and all its remote Screen sessions from the [desktop application menu](../client/product.md#the-desktop-entry). Stopping keeps its pairing and Workspace.

Watching leaves Bots running. A remote owner can choose Take control when the Local Computer offers verified input. At most one actor holds control of the physical Screen across all its Bots.

While control is held, their Screen and application Actions wait. I’m done gives the Screen back. Local application control can be ready independently of the pixel screen.

A worker-backed Hosted Computer's panel states Asleep, Setting up, or Awake. Its Screen frame says that the Computer is asleep or starting until the Screen opens.

| Action | What happens |
| --- | --- |
| Watch | The User sees the Screen; the Bots on it keep working |
| Take control | The User gets the keyboard and mouse; the Bots on that Screen pause, and their other work continues |
| I'm done | The Bots on that Screen resume |

One User holds a Screen's control at a time. Another User watches the Screen, and its input changes nothing.

While a User holds a Bot's Screen, that Bot yields before its next Action: the Action does not run, and the Run waits. When I'm done gives the Screen back, the Run resumes, looks at the Screen again, and continues.

A Bot that decided from a picture older than the last change of control looks at the Screen again before its next input Action, even after I'm done.

A Bot whose Screen changed hands while it decided stands aside before its next input Action, even when it had not looked yet.

Control belongs to the User rather than to one client: a client that reconnects keeps it, and a Screen returns to its Bots once no client has watched it for a while. Control is live: a restart of the Space gives every Screen back at once.

A Bot can ask the User to take control with a Control request, for example to sign in. The Control request Card offers Take control and Not now. Take control waits for the User to hold the Screen, and Not now continues the Run without them.

A User who already holds the Screen takes the request by accepting it, and I'm done resumes the Run.

The browser client shows this panel as the third column of a wide Chat. This section states the target above; the column is its current stand-in.

The column draws the Screen in a rounded frame. For a worker-backed Hosted Computer the frame points to the Chat's Screen control.

A Hosted Computer without a Screen says it has no Screen and runs commands and files only, and a Local Computer shows its reported screen capability. It states the Computer's name, kind, status, sharing, and Workspace, and the Chat's current work, in quiet hairline rows.

A remote Local Computer with an available Screen offers Watch in the column. [client](../client/product.md#the-computer-panel) owns the column's anatomy and copy.

## Permissions

A Local Computer reports the operating-system permissions its screen actions need. A Computer whose screen actions require no operating-system permission reports an empty list, and a Hosted Computer reports no operating-system permission.

[Design](design.md#permissions) owns each permission's kind and how its state reads.

The machine's owner grants a permission in the machine's own system settings; Neha never grants one. A User on another machine reads that the authorization happens on the Computer's machine and cannot open those settings from there.

The Space refreshes a connected Computer’s permission observations.

## Local application control

Only the owner of a Local Computer can use application control. The Bot gets `app_windows`, `app_snapshot`, `app_click`, `app_type`, `app_set_value`, and `app_scroll` when the Computer's pinned native driver is ready and the required operating-system permission is granted. Windows reports that permission as `accessibility`.

A Local Computer can offer application control while its pixel screen capability is false. The Computer panel shows the two capabilities independently.

The first application-control action asks with the reason `first_app_control`. Allow covers the rest of that run.

Always allow covers only the six application tools for that Bot, that Acting User, and that Local Computer. Shell commands keep their own Approvals and Approval rules.

A Hosted Computer never offers these tools. The first version has no `app_key` tool.

The Bot lists windows, takes a snapshot of one window, and uses the qualified refs in that snapshot. A ref belongs to the Bot's latest snapshot and window process.

A new snapshot replaces the old one. A changed or missing window, process, or ref makes the action fail as stale, and the Bot MUST list windows and take a fresh snapshot.

Neha, its desktop app, and their driver or helper children are not targets. The Computer refuses a target whose process ownership it cannot verify.

The machine's owner grants the operating-system permission in the machine's own settings. On macOS, the Accessibility grant belongs to the responsible process that macOS identifies. The signed desktop app and a Terminal launch can require separate checks; Neha does not promise that one launch's grant covers another.

After the owner grants a newly missing permission, the Local Computer MUST reconnect before Neha negotiates application-control readiness again.

Application control is not live viewing or control handoff. Background operation without focus depends on the platform backend and remains unverified until the real-machine checks pass.

## What a Bot can do

A Bot runs commands and reads and writes files. On a worker-backed Hosted Computer it also operates its own Screen and browser.

On a ready Local Computer it can operate application windows through accessibility refs. The Local Computer panel shows screen capability and permissions.

A Bot on a Hosted Computer starts in its own directory inside its Computer's Workspace, and its shell can reach the rest of that Workspace.

On a Local Computer, a Bot starts in its own directory inside its Computer's Workspace, and its default write range is that directory. With granted folders it reads its Workspace, its granted folders, a selected toolchain, and the system's runtime environment.

The machine user's home is not readable by default. The Computer's own configuration directory and a fixed list of user-sensitive paths stay unreadable even inside a granted folder; [Design](design.md#isolation) owns the lists and their enforcement.

A folder the owner grants is read-write or read-only. A read-write grant lets the Bot read and change the folder; a read-only grant lets it read and list the folder and leaves the folder unchanged.

A user-sensitive path such as `~/.ssh`, a cloud credential store, a keychain, or a browser profile cannot be granted. The Computer refuses it both ways, and no approval card MAY allow it.

A read outside what the Computer lets the Bot read waits for its owner when the Computer states that reach. The card offers one read, a lasting read-only grant of the folder, or Deny. A read of the Computer's configuration or a user-sensitive path is refused without a card.

A standing grant, the run's directory, or the run's working directory MUST NOT contain a user-sensitive path. The Computer refuses such a root, so an inherited capability cannot reach the store through its parent.

A one-off read or write answer MAY name a folder that contains one; it serves that action's file tools, and each file is still refused on its own.

A Windows Local Computer's shell runs under a read-and-write restricted token at Low integrity. It reads the Bot folder, its grants, the selected toolchain, and the system directories, and it cannot read the rest of the machine user's profile.

It can write and delete in the Bot folder, a private temporary directory, and granted or run directories that pass the Windows fence checks.

The read-and-write restricted token requires PowerShell 7 (`pwsh`). A Computer that cannot start the fence with it MUST fail its startup probe instead of serving without read isolation.

The Computer's configuration directory is hidden from that shell by a mandatory read label and from granted-mode file tools by daemon path checks; the restricted token is the shell's read boundary for everything else. Grants, full access, and a run directory use the same access model as Linux.

A Windows Bot folder that contains a hard link, reparse point, or special file is refused until it is cleaned.

The Computer applies its capability ACE and Low label to entries a write root already held, and its read ACE to entries a read-only root already held, within a bounded scan. A tree beyond that bound MUST fail the command or grant closed.

A one-off answer's changes MUST be removed when the command ends. A standing write grant's existing entries keep the capability ACE and Low label after the command, and revoking the grant does not remove them from those entries; this is an **Experimental** deviation.

On a Computer that several Bots share, one Bot at a time controls the keyboard and mouse.

On a Local Computer, the owner chooses granted folders or full access according to the capabilities the Computer reports.

A Local Computer states which access it supports, including granted folders, full access, and a run directory. A client offers only what the Computer states.

The browser disables the controls a Computer does not support. The CLI refuses a command that asks for them and names what the Computer does not support. An owner always revokes a grant and turns full access off.

A Local Computer also states its path style. A Windows Computer accepts drive-letter absolute folder paths, folds `/` to `\`, and uppercases the drive letter.

A Windows Computer refuses UNC and device paths, drive-relative paths, `..`, NUL, and components ending in a space or dot. Windows path comparisons ignore ASCII case and require a `\` component boundary.

A Windows drive root cannot be a granted folder. A path whose Windows case cannot be compared safely asks for approval.

A Bot cannot move to a Computer whose path style cannot read its recorded grants. The command asks the owner to revoke those grants first.

A pending Approval keeps the scope it showed when it was written. After its Bot moves, it can allow that Action once but cannot add a lasting Approval rule or Grant to the new Computer.

A Local Computer also states whether it fences a Bot's run. A Computer that serves no fence runs a Bot's shell with the machine user's own rights, and one that has not answered yet is shown as waiting rather than named either way.

With granted folders, a Bot writes and deletes files only in its Workspace, the granted folders, and the run's own working directory, and it reads only those, its toolchain, and the system's runtime environment. With full access, Neha starts no sandbox, and the Bot writes, deletes, and reads with the machine user's own file rights, including the Computer's configuration directory.

The approval gate applies to full access as it does to granted folders. [Bot](../bot/product.md#asking-before-an-action) covers when a Bot asks.

Full access lets a Bot read the saved pairing, the machine's token, and the CLI's session credential in that directory. The owner accepts that risk when they turn full access on.

A new Local Computer starts with granted folders.

A Bot delivers a file of its Workspace as a File on a Message it sends, and the File lives in the Space from then on. A Bot also takes a File of its conversation into its Workspace. [Message](../messaging/message/product.md#files) covers Files.

## Long-running processes

A Computer MAY run managed long-running processes and PTY sessions for a Bot under the same Workspace and access fence as `shell`. Examples include builds, dev servers, test suites, interactive CLIs, and coding agents such as `pi` or Codex.

- Start a process or PTY session and read incremental output without flooding the Bot's context.
- Send input or interrupt signals mid-flight to steer the session.
- Stop its process tree cleanly and wake the Bot automatically when the session exits.

Neha keeps this layer general-purpose and protocol-neutral; how a Bot drives any specific tool belongs in Skills. An active session keeps a worker-backed Hosted Computer awake, ends on Billing drain, channel disconnect, or explicit stop, and stops with its Run unless detached by an explicit background lifecycle.

## Credentials

On a Local Computer, a Bot uses the machine's own logins: its browser sessions, its keys, and its configuration, as the user set them up.

Under granted-folder isolation on a Local Computer, the machine's owner MAY explicitly bridge a specific installed CLI login directory (such as `~/.codex` or `~/.pi`) for a Bot without granting full access or exposing other protected paths.

A Bot also gets a credential in one of these ways.

| Way | What happens |
| --- | --- |
| A `secret` Vault entry | The Space puts each secret value in an action's environment for a Bot that MAY use the entry, or in a file named by its variable for a `multiline` value, and the Bot's results are scrubbed of it |
| Take control | The User signs in by taking control of the Computer, and the session stays on that Computer |

A credential never appears in a Chat, Group, or Board.

## Revoking a Local Computer

The owner of a Local Computer MAY revoke its access to the Space. Revocation deletes the machine's credential and disconnects its running Computer process; the machine MUST pair again to serve the Space.

The Computer record stays. It is shown offline, its Bots stay assigned and keep chatting, and a Computer tool answers offline until a later pairing creates a new Computer rather than restoring the old credential.

## Gaps

- Managed long-running process and PTY sessions with incremental output reads, mid-flight input, and exit wakeup are not yet implemented; Bots currently rely on short-timeout `shell` commands and polling.
- Explicit Local Computer bridging for a User's existing CLI login state (such as `~/.codex` or `~/.pi`) under granted-folder isolation is not yet implemented; Bots currently use Vault API keys or full access.
- A process-local Hosted Computer has no on-demand stop; it is always awake.
- Removing the last Bot from a Hosted Computer does not remove its Worker or Workspace root.
- Saving a Workspace and restoring one are not yet specified.
- Local application control has no completed real-machine acceptance for Windows UIA, macOS AX/TCC, or Linux AT-SPI2.
- Windows and macOS Local viewing and remote input still need physical-machine acceptance. An older Local daemon that advertises viewing alone offers a read-only watch.
- A Screen shows one display. Multiple displays are not specified.
- The Computer is the security boundary. Bots on one Computer share its machine user, files, processes, and display access; a Bot's Screen is separate for attention and control, not for security.
- Revoking a Hosted Computer's credential is not yet specified.
- Whether the Space refuses a reset of the Default Computer is not decided; the browser client offers none, and the CLI still resets a Hosted Computer.
