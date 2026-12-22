# Computer

## Why

A User works across laptops, desktops, and servers, wanting a Bot on each machine that knows its files, logins, and software from any client, phone included.

A Bot runs actions on a Hosted Computer, a Local Computer the User controls, or an SSH Computer they can reach; the User can watch or take control inside Chat.

## Why this way

- **Default Computer out of the box**: New Bots start on their owner's Default Computer and MAY start on or move to any other Computer.
- **Outbound Local and agentless SSH**: Local Computers dial out with no inbound ports; SSH Computers reach hosts over SSH without installing Neha.
- **Honest two-tier execution**: A Hosted Computer runs in a container or minimal root file system, so routine actions need no Approval. A Local Computer runs commands and files natively as the OS user after consent.
- **A Local Computer carries no host OS sandbox**: It gives the Bot the machine's real `PATH`, installed tools, any directory depth, and its symlinks or junctions.
- **Run directly**: On the owner's 1:1 Chat, attended Subagent or delivery, or solo Board Task, `Run directly` runs routine mutations without an Approval. An owner Schedule shares it while clean; after external content, `Auto review` checks a change while proven read-only pipelines stay direct.
- **Resident native application control**: macOS and Windows x64 prefer a verified, signed DSH Computer Use helper; Linux and Windows arm64 keep `agent-desktop`. A Bot observes an accessibility tree (`app_observe`) and runs bounded `app_act` batches against refs a newer observation invalidates.
- **Only guards that prevent real harm**: Local application control MUST refuse Neha's application, desktop, and helper processes. Screenshots stay memory-only pictures; blind Vault fills MUST NOT return value or length; held-input cleanup blocks input until inspection.
- **One execution policy per machine**: The owner chooses `Run directly`, `Ask once`, or `Ask every time` per Local Computer; machines start at `Ask once`. SSH offers only the latter two and resets when its settings change.
- **One working directory per Computer**: A Local Computer's owner sets one working directory; a Bot has no folder setting and only a Run MAY name one. Each Bot works in a folder locked from its name at creation beside an optional shared folder, as on a Hosted Computer.
- **What still guards a Local Computer**: Process-tree cleanup, environment hygiene, and file tools' refusal of Neha's config directories always apply. A non-owner, shared Group or Board, unattended Run, blind Vault fill, and explicit `Ask` MUST still ask.
- **Grants stay in solo containers**: A Computer Grant reaches another owned Local or SSH Computer in solo containers and trusted origins, including owner-watched Subagents. Revoking a Grant stops its background processes.
- **Background processes are terminals**: A Bot MAY leave a process past its Run, from a delivery, or on a granted Local Computer, holding a Board Task until settled. SSH keeps none.
- **Screen inside Chat**: Watching a Computer's screen builds trust; taking control lets a User handle login prompts, dialogs, or browsers inside Chat. Solo Groups and Boards share it with their owner.
- **Semantic work on a Hosted browser**: A Hosted Computer's browser serves a semantic channel over an inherited DevTools pipe with no TCP port. A Bot navigates, reads a bounded snapshot, and acts; a Vault secret fills only after origin check, never reaching the Model or record.
- **Backward-compatible version window**: A Space keeps nearby Local Computer Neha versions working, gating each feature by the version supporting it; protocol versions never reach the User.
- **Update-only maintenance channel**: An older Local Computer MAY hold a maintenance connection only to update and reconnect. Hosted Workers never use it and stay the Supervisor's to rebuild; an out-of-window side says which needs updating.
- **Honest update states and paths**: Owners see whether a Local Computer is online with an update, needs one to connect, runs newer than its Space, or is offline. Only a blocking update asks for attention; an available one stays quiet; each machine names its update path (one-click, Desktop app, or manual).

## Principles

- **Authority belongs to the machine's owner**: Only a Computer's owner pairs a Local Computer, chooses its execution policy, or revokes it; revoking ends the connection and credentials immediately.
- **Isolation is a Hosted property**: A Local Computer is the owner's machine, run with the owner's rights, so its safety comes from consent, ownership, policy, and rules. Fencing host files would defeat the work.
- **A working directory holds no Space state**: It never stores the Space Record, Memory, or Space credentials. Conversation Files cross only as explicit copies; moving a Bot or root moves no files; later Runs use the new root.
- **A missing root fails loudly**: A deleted folder is recreated before a Run starts; an unreachable disk or mount point fails the Run clearly, never falling back.
- **Background process ownership**: A background process belongs to its Conversation, Thread, and Acting User, who MAY reach it from a later Run there. Only its owner, the Computer's owner, or the Bot's owner after withdrawal MAY read or stop it.
- **Coding agents are software, not Plugins**: A coding agent is ordinary software a Computer installs, driven through the same process tools as any program on the machine's `PATH`.
- **Local application control shares the machine's consent**: A Local Computer's first use is one consent covering native execution and application control; afterwards machine policy governs it. `Ask` rules, saved-secret fills, and non-owner or unattended refusal still apply.
- **Control vs Screen separation**: Control and data share one outbound channel; Screen viewing and remote control run on dedicated authenticated connections. Channel loss stops Run-bound commands; background processes survive.
- **MCP belongs to Space or Computer**: Space MCP stays on the Space side with its Vault credentials; SSH credentials never leave Space storage. Computer MCP is the owner's local software on Local or worker-backed Hosted Computers, offered only in the owner's solo containers without a Space Vault credential.
- **SSH credentials import through Vault**: An SSH Computer credential MAY come from a one-off Vault form (`ephemeral_only`) or a saved `ssh` Vault entry. One-off entries end at success or Run end; saved entries persist.

## Gaps

- Multiple displays are not specified: a Screen shows one.
- Wayland capture takes one portal screenshot per frame instead of a PipeWire stream.
- Local Wayland control has no process isolation: input goes to the focused window, so Neha cannot exclude its own. The portal permission is the boundary; control stays read-only unless the owner accepts it.
- Working-directory save/restore and Bot-deletion cleanup are not implemented.
- Physical-machine acceptance for Local app control (DSH helper and fallback), Wayland, and Windows/macOS Screen input is pending; Hosted-worker noVNC needs Docker.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
