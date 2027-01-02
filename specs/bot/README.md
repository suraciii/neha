# Bot

## Why

On a Friday the User creates a writer, gives it one job and two Guidelines, and by the next launch it still knows the Guidelines, voice, and draft locations.

A Bot is an intimate teammate close to the human. It remembers how the User works across Chats, Groups, and Boards, runs continuously in the background, and delegates to Subagents. Through its Computer, it runs software, drives browsers, and leaves a long-running program in a background terminal.

## Why this way

- **Bot-scoped Memory**: Memory belongs to the Bot rather than a single Chat so preferences and context carry across conversations. Behavior evolves through conversation rather than heavy configuration forms.
- **Bot Conversation outlives its Runs**: A Bot keeps one Bot Conversation in each Chat and Thread it takes part in. Its Runs share that conversation and its context, while each Run acts under one Acting User's authority; a Run's end never ends it, and the next Run continues from it.
- **Primary and specialist memory**: A Primary Bot's Owner Memory applies only in the owner's solo containers, while a specialist Bot's Owner Memory is training that applies in every conversation. Current-container memory takes precedence on conflict.
- **Fixed Kernel, extensible Skills**: Neha's built-in tool Kernel stays small and intentional (Run state, Computer primitives, Record operations). Flexible workflows and specialist tools live in Skills and MCP Plugins, and a coding agent is ordinary Computer software driven through the process tools.
- **Primary Bot owns Space management**: Every User has one built-in Primary Bot that cannot be deleted, switched, or shared directly; it MAY still join Groups and Boards. Space management belongs to that Bot alone: it spans the owner's Bots, Computers, Groups, and Boards, routes stray ideas to the right Board, and coordinates work while specialist tools run.
- **Shared authority for Subagents and Automations**: Subagents handle parallel delegation inside a Run, while Schedules, Watchers, and Webhook triggers fire outside the conversation. All stay strictly bounded by their Acting User's authority and [Approvals](approvals.md).
- **Bounded cross-container work**: In a 1:1 Chat, a Bot MAY read its Groups and Boards within the acting User's and Bot's shared access and perform structured tracking writes there. Solo containers run directly, while shared containers MUST ask for one-time confirmation and a shared Group or Board never reads another container's content.

## Principles

- **In-process loop, isolated execution**: The Bot loop runs inside the Space and acts on the world only through Computers, MCP servers, and the Record; it never reads Space host secrets.
- **Acting User authority**: New Bots default to their owner's Default Computer and MAY start on or move to another Computer. When shared, every Action runs strictly under the Acting User's authority.
- **Bot-configured MCP identity**: An MCP server with a static credential configured for the Bot runs under that Bot identity; all other authority and Approvals stay with the Acting User.
- **Calm, verified output**: Tool noise stays collapsed by default. The Bot returns verified outcomes (Files, Pages, or clear answers) and pauses for a Question or Approval when human judgment matters.
- **Natural Automations, no visual workflow maze**: Users describe Schedules, Watchers, and Webhook triggers in plain language; Watchers stay lightweight and alert the User only when something matters. A quiet check that needs no attention ends with `NO_REPLY` without a trailing reply or push.
- **Webhook payloads stay untrusted data**: A Webhook trigger runs the saved prompt with the external payload separated as untrusted data. It reuses Automation rate limits, quiet `NO_REPLY` output, and the `UnattendedExternal` external-taint approval boundary.
- **Split by context domain and permission boundary**: Bot boundaries follow durable context and authority, not role titles. A new Bot earns its place only when its durable context or authority would otherwise dilute or overreach another's.
- **Protect human attention**: Pull the recorded context and proceed on a stated reasonable assumption. Interrupt the User only for a high-risk Approval, a critical decision that cannot be inferred, or a real failure.
- **One digest, not a stream**: After an absence, the Primary Bot MAY summarize waiting requests and recent Task results in one collapsible card. It never writes per-event receipt Messages into the Chat, and fewer than two items stay silent.
- **Per-Thread concurrency, exclusive Screen**: A Bot runs one active Run per Chat and per Thread, while different Chats and sibling Threads MAY run in parallel up to a per-Bot limit. Across concurrent Runs, a Screen MUST stay leased to one Run at a time.
- **Stop pauses, it does not restart**: A User Stop ends the active Run, not the Bot Conversation. A Task-bound Run stopped by a User leaves the Task `paused` once no other Run remains active; the Task is never auto-claimed until the User resumes it.
- **Templates are static, stripped snapshots**: A Bot template carries the Bot's instructions, Guidelines, Skills, recommended Plugins, setup notes, and starter prompts, never its Notes, Chats, Files, Pages, Vault, or authority. Importing it starts a fresh Bot without Grants, Approval rules, Automations, or script execution.
- **Public Bot template links stay isolated**: A published link serves a read-only snapshot and reuses the Public Page isolation boundary without exposing the source Space. Its owner MAY update or revoke it, and fetching a template from a link follows the deployment's outbound access policy.
- **Temporary chat links stay text-only and short-lived**: A Temporary chat link reuses the Public Page origin and expires after 24 hours without renewal. It exposes only the Bot's instructions and owner Guidelines, bills the owner, and revokes on owner action, deletion, or Personal Model use.

## Non-goals

- Visual node-graph workflow editors, raw cron/RRULE authoring, or inbound email gateways and vendor-specific webhook adapters for Automations.

## Gaps

- Uploading or generating custom Bot pictures is not yet specified.
- A Watcher still compares output deterministically before waking the Bot; it cannot ask a Model to judge an unchanged check.
- The Model cannot initiate a standalone Approval on its own; only built-in gates and Ask rules trigger Approvals.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S3 · A team in the open](../USER-STORIES.md#s3--a-team-in-the-open)
- [S5 · Open a Board when work grows](../USER-STORIES.md#s5--open-a-board-when-work-grows)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
