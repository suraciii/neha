# Documentation

These pages explain how to build, run, and evaluate Neha. They describe the product as it is used; they do not define product contracts.

Contracts live in [../specs/](../specs/). Domain terms live in [../CONTEXT.md](../CONTEXT.md). Engineering practices live in [../eng/](../eng/). The security policy is [../SECURITY.md](../SECURITY.md).

## Guides

- [Install Neha](install.md) — pick a Docker Compose stack, the Linux archive, the Android APK, the Windows installer, or a source build.
- [Building and verification](building.md) — requirements, commands, and gates.
- [Quick start: chat with a Bot](quickstart.md) — run a Space from a source build, connect a Provider, and talk to a Bot.
- [Voice input and read-aloud](voice.md) — dictate a message in a Chat, Group, or Board Task, tidy spoken text, and read Bot replies aloud with independently chosen speech Models.
- [Usage and Run limits](usage.md) — read token Usage for a Run or Bot, read a finished Run's folded call summary, find Provider costs and limits, and understand Run and Automation bounds.
- [Diagnostics](diagnostics.md) — read the structured logs, raise the level, and find the report a failed start leaves.
- [Share a Space with other people](users.md) — the Space Owner, Admin, and Member roles, Space invitations, and who administers the Space.
- [Chat in a Group](groups.md) — shared history, member management, mentions, replies, parallel Bots, and Group Approvals.
- [Boards and Tasks](boards.md) — start a solo or shared Board, assign work to Bots, and follow each Task's Thread.
- [Serve a Space on a domain](deploying.md) — put a TLS proxy in front, install the client on a phone, and keep the listener on loopback.
- [Run a Neha Relay](relay.md) — self-host the relay that gives a Local Space a public HTTPS address, configure invite tokens, and connect a computer through it.
- [Reach a Local Space from a phone or another computer](remote-access.md) — choose a relay, Tailscale Serve, or a reverse proxy, and connect a phone by scanning its QR code.
- [Host many Spaces on one deployment](multi-space.md) — turn on Hosted mode, run Spaces from the Console, and keep each Space's data apart.
- [Use Neha on Android](android.md) — install the APK, connect a Space, and know what the shell does.
- [Run a Space in containers](container.md) — build and run a Hosted Space with Docker Compose, Caddy, and one Worker per Hosted Computer.
- [Operate a Neha Cluster](cluster.md) — run the Kubernetes Gateway, Host, Space, and Supervisor roles; roll out schema changes; run more than one compute pool; drain nodes; monitor leases; archive silent Workspaces; and back up PostgreSQL and S3.
- [Notifications](notifications.md) — enable Web Push on a phone or desktop, read why a client cannot subscribe, use the desktop app's native notices, and mute a Bot, Group, or Space.
- [Chat channels](channels.md) — Connect a WeChat (ClawBot) account to a Space.
- [Feature toggles and experimental features](features.md) — configure Deployment flags, manage experimental features in Settings, and use `neha feature`.
- [Computers](computer.md) — the Default Computer a new Bot starts on, extra Hosted Computers and their sharing, adding an SSH Computer, pairing the machine that runs the Space, the Local Computer's working directory and its layout, and the Local Computer's execution policy.
- [Let a Bot work on its Computer](tools.md) — the shell and file tools, the Bot's directory inside its working directory, and their limits.
- [Watch and control a Bot's Screen](screen.md) — watch or take control of a Local or Hosted Computer's Screen, follow the Bot's current action, use touch or a trackpad, and switch between the Screen, Processes, and Chat files views.
- [Approvals](approvals.md) — when a Bot asks before an action, how to answer, and lasting Ask and Allow rules.
- [Automations](automations.md) — give a Bot one-time or repeating work, watch a command for changes, read the Automation badge in a Chat, and manage Firings from the top-level view.
- [Skills](skills.md) — give a Bot a Skill, load its instructions, and run the scripts it carries.
- [MCP servers](mcp.md) — connect an MCP server, give its tools to a Bot, and answer their first call.
- [Email](email.md) — connect any IMAP/SMTP mailbox, Fastmail, or Gmail, approve outgoing drafts before sending, and build a daily briefing.
- [Plugins](plugins.md) — install a Plugin from an allowed source, and manage what it brought.
- [Memory](memory.md) — what a Bot keeps as Guidelines and Notes, the scope each Memory entry applies in, and how to read or clear one.
- [Vault](vault.md) — manage your Vault entries in Settings, answer a Bot's Credential request, and read MCP server credentials.
- [Send and receive Files](files.md) — send a file in a Chat, download a File, and let a Bot take and deliver Files.
- [Pages](pages.md) — ask a Bot for a report, share it, rename it, and delete it.
- [Bot templates](bot-templates.md) — share a Bot as a template, publish a read-only public Bot template link, and import one as a new Bot.
- [Storage](storage.md) — where a Space keeps the bytes of its Files and archived Workspaces, and how to use an S3-compatible bucket.
- [Upgrade a Space](upgrading.md) — back up the deployment, replace the binary and the client, read the version and data policy, roll back, and return from Beta to Stable.

New guides are added with the capability they document.
