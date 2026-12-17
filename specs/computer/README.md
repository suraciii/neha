# Computer

## Why

A User works across laptops, desktops, and remote servers, wanting a Bot on each machine that knows its files, logins, and installed software from any client including a phone.

A Bot runs actions on a Hosted Computer, a Local Computer the User controls, or an SSH Computer they can reach. Meanwhile, the User can watch or take control directly inside Chat.

## Why this way

- **Default Computer out of the box**: New Bots start on their owner's Default Computer with zero setup. They MAY start on or move to any Hosted, Local, or SSH Computer.
- **Outbound Local and agentless SSH**: Local Computers dial out to the Space with no inbound ports; SSH Computers reach remote hosts over standard SSH without installing Neha on the target.
- **Honest two-tier execution**: A Hosted Computer runs in a container or minimal root file system, so routine workspace actions need no Approval. A Local Computer runs commands and file tools natively as the machine's OS user after its owner consents.
- **A Local Computer carries no host OS sandbox**: It gives the Bot the machine's real `PATH`, installed tools, any directory depth, and its symlinks or junctions.
- **Allow runs directly**: On the owner's attended Chat or a single-owner private Group or standalone, unarchived Board, Allow runs routine mutations without an Approval. A Run that read external content still asks before a mutation; reads and proven read-only shell pipelines stay direct.
- **Resident native application control**: macOS and Windows x64 Local Computers prefer a verified, signed DSH Computer Use helper; Linux and Windows arm64 keep the `agent-desktop` driver. A Bot observes an application accessibility tree (`app_observe`) and runs bounded action batches (`app_act`) against refs from that observation, which a newer observation invalidates.
- **Only guards that prevent real harm**: Local application control MUST refuse Neha's own application, desktop, and helper processes. Screenshots stay bounded memory-only pictures, blind Vault fills MUST NOT return value or length, and unconfirmed held-input cleanup blocks input until the desktop is inspected.
- **One execution policy per machine**: The owner chooses Allow, Ask first, Ask every, or Paused for each Local Computer. Machines start at Ask first; Allow comes from first use or Settings, Ask first asks once per Bot, Ask every asks before each execution or write, and Paused refuses actions.
- **One working directory per Computer**: A Local Computer's owner sets one working directory, its Workspace root; a Bot has no own folder setting, and only a Run MAY name one. Each Bot works in a folder locked at creation from its name, beside an as-needed shared folder, as on a Hosted Computer.
- **What still guards a Local Computer**: Process-tree cleanup, environment hygiene, and the built-in file tools' refusal of Neha's own configuration directories always apply. A Run that read external content MUST pass an Approval before it mutates the machine; its own commands, reads, and proven read-only shell pipelines stay clean.
- **Background processes are terminals**: A Bot MAY leave a long-running command or an interactive terminal running past its Run. The Computer keeps its output and wakes the Bot when the process exits or goes quiet.
- **Screen inside Chat**: Watching a Computer's screen builds trust, and taking control lets a User handle login prompts, dialogs, or browsers inside Chat whenever human help is needed.
- **Semantic work on a Hosted browser**: A Hosted Computer's browser serves a loopback-only semantic channel inside the Worker. A Bot navigates, reads a bounded text snapshot, and acts; a Vault secret fills only after its HTTPS origin is checked and never reaches the Model or record.

## Principles

- **Authority belongs to the machine's owner**: Only a Computer's owner pairs a Local Computer, chooses its execution policy, or revokes it; revoking ends the connection and credentials immediately.
- **Isolation is a Hosted property**: A Local Computer is the owner's machine, run with the owner's rights, so its safety comes from consent, ownership, policy, and the external-taint boundary. A fence around host files would fail the work it exists to enable.
- **Workspace holds no Space state**: A Workspace never stores the Space Record, Memory, or Space credentials. Conversation Files cross only as explicit copies; moving a Bot or changing the root moves no files, and later Runs use the new root.
- **A missing root fails loudly**: A deleted folder is recreated before a Run starts; an unreachable disk or mount point fails the Run with a clear error, never falling back.
- **Background process ownership**: A background process belongs to its Conversation, Thread, and Acting User, who MAY reach it from a later Run there. Nobody else MAY read it; only its owner, the Computer's owner, or the Bot's owner after withdrawal MAY stop it.
- **Coding agents are software, not Plugins**: A coding agent is ordinary software a Computer installs. A Bot drives it through the same process tools as any other long-running program, using the machine's own `PATH`.
- **Local application control shares the machine's consent**: A Local Computer's first use is one owner consent covering native execution and application control. Afterwards application control follows the machine policy and external-taint boundary, while explicit `Ask`/`Deny` rules, saved-secret fill confirmation, and non-owner or unattended refusal still apply.
- **Control vs Screen separation**: Control and data share one outbound channel while Screen viewing and remote control run on dedicated authenticated connections. Channel loss stops Run-bound commands cleanly; background processes survive it.
- **MCP belongs to Space or Computer**: Space MCP stays on the Space side with its Space Vault credentials; SSH credentials never leave Space storage. Computer MCP is the owner's local software, native on Local and container-fenced in a worker-backed Hosted Computer, reached over its channel without a Space Vault credential.
- **SSH credentials import through Vault**: An SSH Computer credential MAY be imported in conversation from a one-off Vault form (`ephemeral_only`) or a User-authorized saved `ssh` Vault entry. A one-off entry is destroyed on successful creation or at Run end; a saved entry is preserved.

## Gaps

- Multiple displays are not specified yet: a Screen shows one display.
- Wayland capture takes one portal screenshot per frame instead of a PipeWire stream.
- Local Wayland control has no process-isolation protection: the compositor routes input to whatever window has focus, so Neha cannot exclude its own windows. The portal's user permission is the security boundary; control stays read-only unless the machine's owner accepts that unfenced risk and enables it.
- Workspace save/restore and Workspace cleanup on Bot deletion are not yet implemented.
- Full physical-machine verification for Local application control (macOS/Windows DSH CUA helper and Linux/Windows arm64 `agent-desktop` fallback), Wayland viewing/control, and Windows/macOS Screen viewing and input remains incomplete.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
