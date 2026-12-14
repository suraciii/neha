# Computer

## Why

A User works across laptops, desktops, and remote servers, wanting a Bot on each machine that knows its files, logins, and installed software from any client including a phone.

A Bot runs actions on a Hosted Computer, a Local Computer the User controls, or an SSH Computer they can reach. Meanwhile, the User can watch or take control directly inside Chat.

## Why this way

- **Default Computer out of the box**: New Bots default to their owner's Default Computer with zero setup. They MAY start on or move to any Hosted, Local, or SSH Computer.
- **Outbound Local and agentless SSH**: Local Computers dial out to the Space with no inbound ports; SSH Computers reach remote hosts over standard SSH without installing Neha on the target.
- **Scoped access and Grants**: Every Bot works inside its own Workspace by default. Explicit owner Grants extend reach to chosen host folders or another Computer without full machine access.
- **Full access as a normal terminal**: Enabling full access runs a Bot's shells in the machine user's normal terminal environment with Neha daemon variables stripped. Installed CLIs such as coding agents then work directly.
- **Background processes are terminals**: A Bot MAY leave a long-running command or an interactive terminal running past its Run. The Computer keeps its output and wakes the Bot when the process exits or goes quiet.
- **Screen inside Chat**: Watching a Computer's screen builds trust, and taking control lets the User step directly into login prompts, dialogs, or browsers inside Chat whenever human help is needed.

## Principles

- **Authority belongs to the machine's owner**: Only a Computer's owner pairs it, grants folders, enables full access, or revokes it; revoking ends the connection and credentials immediately.
- **Workspace holds no Space state**: A Workspace never stores the Space Record, Memory, or Space credentials. Conversation Files cross only as explicit copies, and moving a Bot never migrates local working files.
- **Background process ownership**: A background process belongs to its Conversation, Thread, and Acting User, who MAY reach it from a later Run there. Nobody else MAY read it; only its owner, the Computer's owner, or the Bot's owner after access was withdrawn MAY stop it.
- **Coding agents are software, not Plugins**: A coding agent is ordinary software a Computer installs. A Bot drives it through the same process tools as any other long-running program.
- **Control vs Screen separation**: Control and data share one outbound channel while Screen viewing and remote control run on dedicated authenticated connections. Channel loss stops Run-bound commands cleanly; background processes survive it.
- **MCP never runs on a Computer**: MCP servers run on the Space host or remotely. SSH Computer credentials stay sealed in Space secrets and never enter Events, logs, Vault, Workers, or Bot context.

## Gaps

- Workspace save/restore, multiple displays, and Workspace cleanup on Bot deletion are not yet implemented.
- Full physical-machine verification for Local application control and Windows/macOS Screen viewing and input remains incomplete.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
