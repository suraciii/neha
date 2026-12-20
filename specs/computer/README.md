# Computer

## Why

A User works across laptops, desktops, and remote servers, wanting a Bot on each machine that knows its files, logins, and installed software from any client including a phone.

A Bot runs actions on a Hosted Computer, a Local Computer the User controls, or an SSH Computer they can reach. Meanwhile, the User can watch or take control directly inside Chat.

## Why this way

- **Default Computer out of the box**: New Bots start on their owner's Default Computer with zero setup and MAY start on or move to any Hosted, Local, or SSH Computer.
- **Outbound Local and agentless SSH**: Local Computers dial out with no inbound ports; SSH Computers reach remote hosts over standard SSH without installing Neha.
- **Honest two-tier execution**: A Hosted Computer runs in a container or minimal root file system, so routine workspace actions need no Approval. A Local Computer runs commands and files natively as the OS user after owner consent.
- **A Local Computer carries no host OS sandbox**: It gives the Bot the machine's real `PATH`, installed tools, any directory depth, and its symlinks or junctions.
- **Allow runs directly**: On the owner's 1:1 Chat, attended Subagent or delivery, or solo Board Task, Allow runs routine mutations without an Approval. An owner Schedule shares that trust while clean; after external content, `Auto review` checks a change while reads and proven read-only pipelines stay direct.
- **Resident native application control**: macOS and Windows x64 prefer a verified, signed DSH Computer Use helper; Linux and Windows arm64 keep the `agent-desktop` driver. A Bot observes an accessibility tree (`app_observe`) and runs bounded `app_act` batches against refs a newer observation invalidates.
- **Only guards that prevent real harm**: Local application control MUST refuse Neha's own application, desktop, and helper processes. Screenshots stay bounded memory-only pictures, blind Vault fills MUST NOT return value or length, and held-input cleanup blocks input until inspection.
- **One execution policy per machine**: The owner chooses Allow, Ask first, or Ask every for each Local Computer, Home or granted; machines start at Ask first. An SSH Computer instead starts at Ask every, offers only Ask every or Run directly, and resets when its connection settings change.
- **One working directory per Computer**: A Local Computer's owner sets one working directory, its Workspace root; a Bot has no own folder setting and only a Run MAY name one. Each Bot works in a folder locked from its name at creation beside an as-needed shared folder, as on a Hosted Computer.
- **What still guards a Local Computer**: Process-tree cleanup, environment hygiene, and file tools' refusal of Neha's configuration directories always apply. A non-owner, shared Group or Board, unattended Run, blind Vault fill, and explicit `Ask` rule MUST still ask.
- **Grants stay in solo containers**: A Computer Grant lets a Bot reach another owned Local or SSH Computer only in the owner's solo containers and trusted origins. Revoking a Grant stops background processes on that Computer.
- **Background processes are terminals**: A Bot MAY leave a long-running command or terminal past its Run, from a Subagent delivery, or on a granted Local Computer in a solo container. An SSH Computer keeps no background process; the Computer wakes the Bot on exit or idle.
- **Screen inside Chat**: Watching a Computer's screen builds trust, and taking control lets a User handle login prompts, dialogs, or browsers inside Chat. Solo Groups and Boards share that control with their owner.
- **Semantic work on a Hosted browser**: A Hosted Computer's browser serves a semantic channel over an inherited DevTools pipe with no TCP port. A Bot navigates, reads a bounded snapshot, and acts; a Vault secret fills only after its HTTPS origin is checked, never reaching the Model or record.

## Principles

- **Authority belongs to the machine's owner**: Only a Computer's owner pairs a Local Computer, chooses its execution policy, or revokes it; revoking ends the connection and credentials immediately.
- **Isolation is a Hosted property**: A Local Computer is the owner's machine, run with the owner's rights, so its safety comes from consent, ownership, policy, and explicit rules. A fence around host files would defeat the work.
- **Workspace holds no Space state**: A Workspace never stores the Space Record, Memory, or Space credentials. Conversation Files cross only as explicit copies; moving a Bot or changing the root moves no files, and later Runs use the new root.
- **A missing root fails loudly**: A deleted folder is recreated before a Run starts; an unreachable disk or mount point fails the Run with a clear error, never falling back.
- **Background process ownership**: A background process belongs to its Conversation, Thread, and Acting User, who MAY reach it from a later Run there. Nobody else MAY read it; only its owner, the Computer's owner, or the Bot's owner after withdrawal MAY stop it.
- **Coding agents are software, not Plugins**: A coding agent is ordinary software a Computer installs, driven through the same process tools as any program, using the machine's own `PATH`.
- **Local application control shares the machine's consent**: A Local Computer's first use is one consent covering native execution and application control; afterwards application control follows machine policy. Explicit `Ask` rules, saved-secret fill confirmation, and non-owner or unattended refusal still apply.
- **Control vs Screen separation**: Control and data share one outbound channel while Screen viewing and remote control run on dedicated authenticated connections. Channel loss stops Run-bound commands cleanly; background processes survive it.
- **MCP belongs to Space or Computer**: Space MCP stays on the Space side with its Space Vault credentials, while SSH credentials never leave Space storage. Computer MCP is the owner's local software on Local or worker-backed Hosted Computers, offered only in the owner's solo containers without a Space Vault credential.
- **SSH credentials import through Vault**: An SSH Computer credential MAY be imported from a one-off Vault form (`ephemeral_only`) or a User-authorized saved `ssh` Vault entry. A one-off entry is destroyed on success or at Run end; a saved entry is preserved.

## Gaps

- Multiple displays are not specified yet: a Screen shows one display.
- Wayland capture takes one portal screenshot per frame instead of a PipeWire stream.
- Local Wayland control has no process-isolation protection: the compositor routes input to whatever window has focus, so Neha cannot exclude its own windows. The portal's user permission is the security boundary; control stays read-only unless the machine's owner accepts that unfenced risk and enables it.
- Workspace save/restore and Workspace cleanup on Bot deletion are not yet implemented.
- Physical-machine acceptance for Local app control (DSH helper and agent-desktop fallback), Wayland, Windows/macOS Screen input remains pending. Linux tests cover Local screen/app, browser, MCP, taint, review targets; Hosted-worker noVNC needs Docker.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
