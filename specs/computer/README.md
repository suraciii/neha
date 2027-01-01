# Computer

## Why

A User wants a Bot on each machine that knows its files, logins, and software from any client, phone included.

A Bot acts on a Hosted Computer, an owned Local Computer, or a reachable SSH Computer; the User can watch or control it in Chat.

## Why this way

- **Default Computer out of the box**: New Bots start on their owner's Default Computer and MAY use others.
- **Outbound Local and agentless SSH**: Local Computers dial out, no inbound ports; SSH needs no Neha install.
- **Honest two-tier execution**: Hosted routine actions need no Approval in a container or minimal root; Local ones run natively after consent.
- **No host OS sandbox**: A Local Computer gives the Bot real `PATH`, installed tools, any directory depth, symlinks or junctions.
- **Run directly**: Routine mutations need no Approval on owner 1:1 Chats, attended Subagent, solo Board Task, or solo wake. Clean Schedules share it; after external content, `Auto review` checks changes and proven read-only pipelines stay direct.
- **Native application control**: macOS and Windows x64 prefer a signed DSH helper; Linux and Windows arm64 keep `agent-desktop`. A Bot reads an accessibility tree and runs re-observation-invalidated batches; one owner grant each.
- **Only real-harm guards**: Local application control MUST refuse Neha's processes, credential apps, and password managers unread. Screenshots stay memory-only; blind Vault fills MUST NOT return value or length; held input blocks until inspection.
- **One execution policy per machine**: Owners choose `Run directly`, `Ask once`, or `Ask every time`; Local starts at `Ask once`, covering watched work and confirmed clean schedules. SSH offers the latter two, resets on settings change, and `Minimal prompts` skips clean Schedule's Local routine confirmation.
- **One working directory per Computer**: The Local owner sets one root; only a Run MAY name another. Each Bot keeps a creation-locked folder beside an optional shared one, as on Hosted.
- **Local Computer guards**: Process cleanup, environment hygiene, config refusal, and machine policy apply; solo wakes follow it like 1:1 Chat and solo Board Tasks. Non-owners, shared Groups or Boards, unattended Watcher Runs, blind Vault fills, and explicit `Ask` MUST ask.
- **Grants stay in solo containers**: A Computer Grant reaches another owned Local or SSH Computer there and in trusted origins, including owner-watched Subagents; revoking stops them.
- **Background processes are terminals**: A Bot MAY leave a process past its Run, from a delivery, or on a granted Local Computer. It holds a Board Task until settled; SSH keeps none.
- **Screen inside Chat**: Watching builds trust; control lets a User handle login prompts, dialogs, or browsers. Solo Groups and Boards share it with their owner.
- **Hosted browser semantic work**: Uses an inherited DevTools pipe, no TCP port; non-card HTTP secret fills need one-time Approval. Secrets fill only after origin check, never reaching Model/record.
- **Backward-compatible version window**: A Space keeps nearby Local Computer versions working, gating by support; protocol versions never reach the User.
- **Update-only maintenance channel**: Older Local Computers MAY keep a maintenance connection only to update/reconnect. Hosted Workers stay the Supervisor's to rebuild; an out-of-window side says what to update.
- **Honest update states and paths**: Owners see whether a Local Computer is online, update-blocked, newer than its Space, or offline. Only blocking updates need attention; each names its path and why.
- **Owner update policy**: Local Computers start at `Ask`. `Auto` closes a process-wide gate, waits for work, and blocks new work until done; failure returns control.
- **Verified updates**: Official and operator releases need a signature; Space builds need explicit trust and a pinned digest. Neha MUST NOT remotely replace package-managed, read-only, development, unsupported, or legacy daemons.
- **Desktop app replacement**: The daemon forwards the Space request to its shell with a short-lived ticket, never its Computer credential; it verifies the feed, stops Local Computers, backs up databases. A shell declaring `desktop_remote_install` in `Hello` as a fact, not a known/advertised capability or missing-feature signal, gets the default-false backward-compatible `install_when_ready` flag.
- **Desktop remote install**: A lockstep pipe carries `DesktopUpdate.auto_install`, shell progress as `UpdateProgress`, and `DesktopUpdateAck` after flush; Space tracks `TrackedUpdate.remote_install` to reconnect `Succeeded`, `RolledBack`, or `Failed`. Old shells stop at ready as `HandedOff` with an honest tray prompt; administrator-only/read-only folders stop honestly.

## Principles

- **Machine owner authority**: Only a Computer's owner pairs a Local Computer, sets its execution or update policy, or revokes it. Revoking ends connection and credentials immediately.
- **Isolation is a Hosted property**: A Local Computer runs with its owner's OS rights, so consent, ownership, policy, and rules keep it safe. Fencing host files would defeat the work.
- **Working directory holds no Space state**: No Space Record, Memory, or credentials. Files cross only by explicit copy; moving a Bot or root moves no files; later Runs use the new root.
- **A missing root fails loudly**: A deleted folder is recreated before a Run; an unreachable disk or mount fails clearly, never falling back.
- **Background process ownership**: A background process belongs to its Conversation, Thread, and Acting User, staying reachable. Only that User, the Computer owner, or the Bot owner after withdrawal MAY read or stop it.
- **Coding agents are software, not Plugins**: A coding agent is ordinary software on a Computer, driven through the same process tools as any `PATH` program.
- **Per-app application control**: One owner answer covers an app's observation, operation, and waiting first-use question; `activate` needs separate consent and `show` stays silent. Machine policy, `Ask` rules, saved-secret fills, shared-container Review, and non-owner or unattended refusal apply.
- **Control vs Screen**: Control and data share an outbound connection; Screen uses dedicated authenticated ones. Channel loss stops Run-bound commands; background processes survive.
- **MCP belongs to Space or Computer**: Space MCP stays Space-side with Vault credentials; SSH credentials stay in Space storage. Computer MCP is owner-installed software in solo containers without Space Vault credentials.
- **SSH credentials via Vault**: An SSH Computer credential MAY come from a one-off or saved Vault `ssh` entry. One-off entries end at success or Run end; saved persist.

## Gaps

- Multiple displays are not specified: a Screen shows one.
- Wayland control has no process isolation: input goes to the focused window, so Neha cannot exclude itself. Portal permission is the boundary; control stays read-only until the owner accepts.
- Working-directory save/restore and Bot-deletion cleanup are unimplemented.
- Physical acceptance for Local app control, Wayland, and Windows/macOS Screen input is pending; noVNC needs Docker.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
