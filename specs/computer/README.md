# Computer

## Why

A User wants a Bot on each machine that knows its files, logins, and software from any client, phone included.

A Bot acts on a Hosted Computer, a Local Computer the User controls, or a reachable SSH Computer; the User can watch or take control in Chat.

## Why this way

- **Default Computer out of the box**: New Bots start on their owner's Default Computer and MAY use another Computer.
- **Outbound Local and agentless SSH**: Local Computers dial out without inbound ports; SSH reaches hosts without installing Neha.
- **Honest two-tier execution**: Hosted routine actions need no Approval inside a container or minimal root file system; Local actions run natively after consent.
- **A Local Computer carries no host OS sandbox**: It gives the Bot the real `PATH`, installed tools, any directory depth, and symlinks or junctions.
- **Run directly**: Routine mutations need no Approval on an owner's 1:1 Chat, attended Subagent or delivery, or solo Board Task. A clean owner Schedule shares it; after external content, `Auto review` checks changes while proven read-only pipelines stay direct.
- **Resident native application control**: macOS and Windows x64 prefer a signed DSH helper; Linux and Windows arm64 keep `agent-desktop`. A Bot observes an accessibility tree (`app_observe`) and runs bounded `app_act` batches invalidated by re-observation.
- **Only guards that prevent real harm**: Local application control MUST refuse Neha's processes. Screenshots stay memory-only; blind Vault fills MUST NOT return value or length; held input blocks until inspection.
- **One execution policy per machine**: The owner chooses `Run directly`, `Ask once`, or `Ask every time`; Local starts at `Ask once`. SSH offers the latter two and resets on a settings change.
- **One working directory per Computer**: The Local owner sets one root; only a Run MAY name another directory. Each Bot keeps a folder locked from its name at creation beside an optional shared folder, as on Hosted.
- **What still guards a Local Computer**: Process-tree cleanup, environment hygiene, and file tools' refusal of Neha's config directories always apply. Non-owners, shared Groups or Boards, unattended Runs, blind Vault fills, and explicit `Ask` MUST still ask.
- **Grants stay in solo containers**: A Computer Grant reaches another owned Local or SSH Computer in solo containers and trusted origins, including owner-watched Subagents. Revoking a Grant stops its background processes.
- **Background processes are terminals**: A Bot MAY leave a process past its Run, from a delivery, or on a granted Local Computer. It holds a Board Task until settled; SSH keeps none.
- **Screen inside Chat**: Watching builds trust; taking control lets a User handle login prompts, dialogs, or browsers in Chat. Solo Groups and Boards share it with their owner.
- **Semantic work on a Hosted browser**: A Hosted browser uses an inherited DevTools pipe with no TCP port. A Bot navigates, reads a bounded snapshot, and acts; Vault secrets fill only after origin check and never reach the Model or record.
- **Backward-compatible version window**: A Space keeps nearby Local Computer Neha versions working, gating each feature by the version supporting it; protocol versions never reach the User.
- **Update-only maintenance channel**: An older Local Computer MAY hold a maintenance connection only to update and reconnect. Hosted Workers never use it and stay the Supervisor's to rebuild; an out-of-window side says which needs updating.
- **Honest update states and paths**: Owners see whether a Local Computer is online, update-blocked, newer than its Space, or offline. Only a blocking update asks for attention; each machine names its update path and why.
- **Owner-controlled update policy**: Local Computers start at `Ask`. `Auto` closes a process-wide gate, waits for work, and blocks new work until done; failure returns control to the owner.
- **Verified update boundary**: Official and operator releases require a valid signature; a Space's own build requires explicit trust and a pinned digest. Neha MUST NOT remotely replace a package-managed, read-only, development, unsupported, or legacy daemon.
- **Desktop owns app replacement**: A Desktop-managed daemon forwards the Space's request to its shell with a short-lived feed ticket, never its Computer credential. The shell verifies the feed, stops Local Computers, backs up Space databases, and waits for restart.

## Principles

- **Authority belongs to the machine's owner**: Only a Computer's owner pairs a Local Computer, chooses its execution or update policy, or revokes it. Revocation ends the connection and credentials immediately.
- **Isolation is a Hosted property**: A Local Computer runs with its owner's OS rights, so its safety comes from consent, ownership, policy, and rules. Fencing host files would defeat the work.
- **A working directory holds no Space state**: It holds no Space Record, Memory, or credentials. Conversation Files cross only as explicit copies; moving a Bot or root moves no files, and later Runs use the new root.
- **A missing root fails loudly**: A deleted folder is recreated before a Run starts; an unreachable disk or mount point fails the Run clearly, never falling back.
- **Background process ownership**: A background process belongs to its Conversation, Thread, and Acting User, who MAY reach it from a later Run. Only that User, the Computer's owner, or the Bot's owner after withdrawal MAY read or stop it.
- **Coding agents are software, not Plugins**: A coding agent is ordinary software installed on a Computer and driven through the same process tools as any program on `PATH`.
- **Local application control shares the machine's consent**: First use covers native execution and application control; afterwards machine policy governs it. `Ask` rules, saved-secret fills, and non-owner or unattended refusal still apply.
- **Control vs Screen separation**: Control and data share one outbound connection; Screen uses dedicated authenticated connections. Channel loss stops Run-bound commands; background processes survive.
- **MCP belongs to Space or Computer**: Space MCP stays Space-side with Vault credentials; SSH credentials never leave Space storage. Computer MCP is owner-installed local software, offered only in the owner's solo containers without a Space Vault credential.
- **SSH credentials import through Vault**: An SSH Computer credential MAY come from a one-off Vault `ssh` entry (`ephemeral_only`) or a saved entry. One-off entries end at success or Run end; saved entries persist.

## Gaps

- Multiple displays are not specified: a Screen shows one.
- Wayland capture takes one portal screenshot per frame instead of a PipeWire stream.
- Local Wayland control has no process isolation: input goes to the focused window, so Neha cannot exclude its own. Portal permission is the boundary; control stays read-only unless the owner accepts it.
- Working-directory save/restore and Bot-deletion cleanup are not implemented.
- Physical-machine acceptance for Local app control, Wayland, and Windows/macOS Screen input is pending; Hosted-worker noVNC needs Docker.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
