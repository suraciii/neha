# Computer

## Why

A User wants a Bot on each machine that knows its files, logins, and software from any client, phone included.

A Bot acts on a Hosted Computer, a Local Computer the User controls, or a reachable SSH Computer; the User can watch or take control in Chat.

## Why this way

- **Default Computer out of the box**: New Bots start on their owner's Default Computer and MAY use others.
- **Outbound Local and agentless SSH**: Local Computers dial out without inbound ports; SSH needs no Neha install.
- **Honest two-tier execution**: Hosted routine actions need no Approval in its container or minimal root; Local actions run natively after consent.
- **A Local Computer carries no host OS sandbox**: It gives the Bot real `PATH`, installed tools, any directory depth, and symlinks or junctions.
- **Run directly**: Routine mutations need no Approval on owner 1:1 Chats, attended Subagent/delivery, solo Board Task, or solo Hosted/Local wake. A clean owner Schedule shares it; after external content, `Auto review` checks changes, proven read-only pipelines stay direct.
- **Native application control**: macOS and Windows x64 prefer a signed DSH helper; Linux and Windows arm64 keep `agent-desktop`. A Bot observes an accessibility tree and runs bounded batches invalidated by re-observation; each app needs one owner grant.
- **Only guards that prevent real harm**: Local application control MUST refuse Neha's processes, system credential apps, and password managers without reading them. Screenshots stay memory-only; blind Vault fills MUST NOT return value or length; held input blocks until inspection.
- **One execution policy per machine**: The owner chooses `Run directly`, `Ask once`, or `Ask every time`; Local starts at `Ask once`, covering watched work and clean schedules once confirmed. SSH offers the latter two and resets on a settings change, and `Minimal prompts` skips a clean Schedule's Local routine confirmation.
- **One working directory per Computer**: The Local owner sets one root; only a Run MAY name another directory. Each Bot keeps a folder locked at creation beside an optional shared folder, as on Hosted.
- **What guards a Local Computer**: Process cleanup, environment hygiene, config refusal, and machine policy apply; solo Hosted/Local wakes follow it like 1:1 Chat and solo Board Tasks. Non-owners, shared Groups or Boards, unattended Watcher Runs, blind Vault fills, and explicit `Ask` MUST still ask.
- **Grants stay in solo containers**: A Computer Grant reaches another owned Local or SSH Computer in solo containers and trusted origins, including owner-watched Subagents; revoking stops them.
- **Background processes are terminals**: A Bot MAY leave a process past its Run, from a delivery, or on a granted Local Computer. It holds a Board Task until settled; SSH keeps none.
- **Screen inside Chat**: Watching builds trust; taking control lets a User handle login prompts, dialogs, or browsers in Chat. Solo Groups and Boards share it with their owner.
- **Semantic work on a Hosted browser**: Uses an inherited DevTools pipe with no TCP port; non-card HTTP secret fills need one-time Approval. Secrets fill only after origin check, never reaching Model or record.
- **Backward-compatible version window**: A Space keeps nearby Local Computer Neha versions working, gating features by their supporting version; protocol versions never reach the User.
- **Update-only maintenance channel**: An older Local Computer MAY keep a maintenance connection only to update/reconnect. Hosted Workers stay the Supervisor's to rebuild; an out-of-window side says which needs updating.
- **Honest update states and paths**: Owners see whether a Local Computer is online, update-blocked, newer than its Space, or offline. Only blocking updates need attention; each machine names its update path and why.
- **Owner-controlled update policy**: Local Computers start at `Ask`. `Auto` closes a process-wide gate, waits for work, and blocks new work until done; failure returns control.
- **Verified update boundary**: Official and operator releases need a valid signature; a Space's own build needs explicit trust and a pinned digest. Neha MUST NOT remotely replace a package-managed, read-only, development, unsupported, or legacy daemon.
- **Desktop owns app replacement**: A Desktop-managed daemon forwards the Space's request to its shell with a short-lived feed ticket, never its Computer credential. The shell verifies the feed, stops Local Computers, backs up databases, and waits for restart.

## Principles

- **Authority belongs to the machine's owner**: Only a Computer's owner pairs a Local Computer, chooses its execution or update policy, or revokes it. Revocation ends the connection and credentials immediately.
- **Isolation is a Hosted property**: A Local Computer runs with its owner's OS rights, so its safety comes from consent, ownership, policy, and rules. Fencing host files would defeat the work.
- **A working directory holds no Space state**: No Space Record, Memory, or credentials. Conversation Files cross only as explicit copies; moving a Bot or root moves no files; later Runs use the new root.
- **A missing root fails loudly**: A deleted folder is recreated before a Run starts; an unreachable disk or mount point fails the Run clearly, never falling back.
- **Background process ownership**: A background process belongs to its Conversation, Thread, and Acting User, who MAY reach it later. Only that User, the Computer's owner, or the Bot's owner after withdrawal MAY read or stop it.
- **Coding agents are software, not Plugins**: A coding agent is ordinary software installed on a Computer and driven through the same process tools as any `PATH` program.
- **Local application control is granted per app**: One owner answer covers an app's observation and operation, and settles a waiting first-use question; `activate` needs separate consent; `show` stays silent. Machine policy, `Ask` rules, saved-secret fills, shared-container Review, and non-owner or unattended refusal still apply.
- **Control vs Screen separation**: Control and data share one outbound connection; Screen uses dedicated authenticated connections. Channel loss stops Run-bound commands; background processes survive.
- **MCP belongs to Space or Computer**: Space MCP stays Space-side with Vault credentials; SSH credentials never leave Space storage. Computer MCP is owner-installed software, offered only in the owner's solo containers without a Space Vault credential.
- **SSH credentials import through Vault**: An SSH Computer credential MAY come from a one-off Vault `ssh` entry or a saved entry. One-off entries end at success or Run end; saved ones persist.

## Gaps

- Multiple displays are not specified: a Screen shows one.
- Local Wayland control has no process isolation: input goes to the focused window, so Neha cannot exclude its own. Portal permission is the boundary; control stays read-only until the owner accepts.
- Working-directory save/restore and Bot-deletion cleanup are not implemented.
- Physical acceptance for Local app control, Wayland, and Windows/macOS Screen input is pending; noVNC needs Docker.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
