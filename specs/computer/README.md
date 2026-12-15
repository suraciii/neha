# Computer

## Why

A User works across laptops, desktops, and remote servers, wanting a Bot on each machine that knows its files, logins, and installed software from any client including a phone.

A Bot runs actions on a Hosted Computer, a Local Computer the User controls, or an SSH Computer they can reach. Meanwhile, the User can watch or take control directly inside Chat.

## Why this way

- **Default Computer out of the box**: New Bots default to their owner's Default Computer with zero setup. They MAY start on or move to any Hosted, Local, or SSH Computer.
- **Outbound Local and agentless SSH**: Local Computers dial out to the Space with no inbound ports; SSH Computers reach remote hosts over standard SSH without installing Neha on the target.
- **Honest two-tier execution**: A Hosted Computer runs inside a real container or a minimal root file system, so its routine workspace actions need no Approval. A Local Computer runs Bot commands and file tools natively as the machine's own OS user after its owner consents.
- **A Local Computer carries no host OS sandbox**: Native execution gives the Bot the machine's real `PATH`, installed toolchains, any directory depth, and the symlinks or junctions the machine serves.
- **Allow runs directly**: On the owner's attended Chat or a single-owner private Group or standalone, unarchived Board, Allow runs routine mutations without an Approval. A Run that read external content still asks before a mutation; reads and proven read-only shell pipelines stay direct.
- **One execution policy per machine**: The owner chooses Allow, Ask first, Ask every, or Paused for each Local Computer; confirming the desktop first-run acknowledgment sets Allow. Ask first asks once for each Bot, Ask every lets reads run and asks before each execution or write, and Paused refuses new actions while the pairing stays connected.
- **Working folders**: A Bot on a Local Computer MAY have a working folder, and the Local Computer MAY have a default working folder for its Bots. A Run resolves its directory in order: its explicit Run directory, the Bot's working folder, the Local Computer's default working folder, then the Bot's own folder in its Workspace.
- **What still guards a Local Computer**: Process-tree cleanup, environment hygiene, and the built-in file tools' refusal of Neha's own configuration directories always apply. A Run that read external content MUST pass an Approval before it runs a mutation on the machine; its own commands, reads, and proven read-only shell pipelines stay clean.
- **Background processes are terminals**: A Bot MAY leave a long-running command or an interactive terminal running past its Run. The Computer keeps its output and wakes the Bot when the process exits or goes quiet.
- **Screen inside Chat**: Watching a Computer's screen builds trust, and taking control lets the User step directly into login prompts, dialogs, or browsers inside Chat whenever human help is needed.

## Principles

- **Authority belongs to the machine's owner**: Only a Computer's owner pairs a Local Computer, chooses its execution policy, or revokes it; revoking ends the connection and credentials immediately.
- **Isolation is a Hosted property**: A Local Computer is the owner's machine, run with the owner's rights, so its safety comes from consent, ownership, policy, and the external-taint boundary. A fence around host files would fail the work it exists to enable.
- **Workspace holds no Space state**: A Workspace never stores the Space Record, Memory, or Space credentials. Conversation Files cross only as explicit copies, and moving a Bot never migrates local working files.
- **Background process ownership**: A background process belongs to its Conversation, Thread, and Acting User, who MAY reach it from a later Run there. Nobody else MAY read it; only its owner, the Computer's owner, or the Bot's owner after access was withdrawn MAY stop it.
- **Coding agents are software, not Plugins**: A coding agent is ordinary software a Computer installs. A Bot drives it through the same process tools as any other long-running program, using the machine's own `PATH`.
- **Control vs Screen separation**: Control and data share one outbound channel while Screen viewing and remote control run on dedicated authenticated connections. Channel loss stops Run-bound commands cleanly; background processes survive it.
- **MCP never runs on a Computer**: MCP servers run on the Space host or remotely. SSH Computer credentials stay sealed in the Space's SSH storage and never enter Events, logs, Workers, or Bot context.
- **SSH credentials import through Vault**: An SSH Computer credential MAY be imported in conversation from a one-off Vault form (`ephemeral_only`) or a User-authorized saved `ssh` Vault entry. A one-off entry is destroyed in the same transaction on successful creation or at Run end; a saved entry is preserved.

## Gaps

- Multiple displays are not specified yet: a Screen shows one display.
- Wayland capture takes one portal screenshot per frame instead of a PipeWire stream, and pointer input requires the screenshot and ScreenCast stream to share one shape.
- Local Wayland control is read-only by default unless the machine's owner opts in with `NEHA_WAYLAND_UNFENCED_CONTROL=1`, accepting unfenced input to focused windows without Neha's own-window protection.
- The Computer closes the Wayland portal remote-control session on control release, viewer departure, or channel end. An unconfirmed or failed close leaves the session closing: new input and a replacement session are refused, and the next release, departure, or channel end retries it.
- A portal that never answers can only be retried; its grant remains with the portal until it answers or the daemon exits.
- Workspace save/restore and Workspace cleanup on Bot deletion are not yet implemented.
- Full physical-machine verification for Local application control, Wayland desktop viewing/control, and Windows/macOS Screen viewing and input remains incomplete.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
