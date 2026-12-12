# Bot

A Bot is a persistent identity with its own memory, Home Computer, and conversation stream. This page owns core Bot lifecycle, capabilities, and Run interaction; [design.md](design.md) states technical boundaries.

## Authority

Owned by bot. Depends on [Computer](../computer/product.md#what-a-bot-can-do), [Messaging](../messaging/product.md), [Space](../space/product.md), [Model](../model/product.md), [Vault](../vault/product.md), [Plugin](../plugin/product.md), and [Board](../board/product.md#blocked-work).

Sub-topics own [Approvals](approvals/product.md), [Memory and history](memory/product.md), [Subagents](subagent/product.md), and [Automations](automation/product.md). [Client](../client/product.md#bots) owns the details panel, [Library](../library/product.md#pages) owns Pages and Library views, and [Group](../messaging/group/product.md#who-answers) owns Group subscriptions and Handoff routing.

## Laws

1. A Bot has exactly one owner.
2. A Bot's memory belongs to the Bot and moves with it across Computers.
3. A new Bot starts on its owner's Default Computer unless its owner names another Computer they own.
4. Actions a Bot takes for another User run under that User's authority, never the owner's.
5. Sending a Message MUST NOT stop a Run in progress; only Stop ends an active Run.

## Creating a Bot

- **Creation**: New Bot requires a connected Provider and default Model; first-run setup asks for a Provider, never a Bot name. Creating a Bot takes a name and optional picture (defaulting to a persisted `dice` avatar), places it on the chosen owned Computer, and opens its Chat.
- **First Bot**: Unless [Space settings](../space/product.md) disable First Bot, the Space offers one `Neha` Bot per User on their Default Computer. It runs even before a Provider or default Model exists so onboarding happens inside its Chat.
- **First Bot triggers**: The offer runs once per User—at join, next connection without a Primary Bot, Provider write, or first Local Computer pairing. When no Hosted Computer is available it attaches to that Local Computer, and deletion never re-triggers it.
- **Model readiness**: Without a default Model, New Bot hides while existing Bots with their own Model keep running. A Bot works once its Model is connected and supports tool calling.
- **Model & thinking**: Owners MAY set or clear a Bot's Model and thinking level ([Model](../model/product.md)); simultaneous set and clear refuses, and incompatible pairs name the required reset. Unavailable Models keep their selection and fail on next Run; clearing without a Space default leaves none.
- **Personal Models**: Only a private Bot (`owner_only`, in no Group, and on no shared Board) MAY choose a Personal Model.

## Primary Bot

- **Eligibility & switching**: Only an owned Bot MAY be Primary Bot; shared Bots are never primary, and no other User reads the choice. The initial offered Bot fills the slot; the owner switches it in Bot details, the roster menu, or [the CLI](../cli/product.md).
- **Fallback & routing**: No control empties the slot while owning a Bot; deleting Primary Bot falls back to the first owned Bot with no Event. The roster pins it first, clients open its Chat, CLI commands omitting `--bot` target it, and under Space management it spans the owner's Boards.

## Managing Bots, Groups, and Boards

- **Toggle & gating**: `manage_bots` defaults off (on for initial `Neha`, off for tool-created Bots); only the owner changes it via UI or `neha bot set <bot> --manage-bots on|off`. Tools appear only when the Acting User is the owner (never shared-Bot callers), and Skills add no authority.

| Capability | Permitted scope |
| --- | --- |
| Read metadata (`space_list_*`, `space_read_board`) | Owner's Bots (instructions, flags, Computer/online state, Model, thinking, access, enabled Skills/MCP servers, Run status), Computers, readable Groups, readable active/archived Boards (Canvas summary, Tasks, blocked counts, claimants, recent Outputs), and available Models/Skills/MCP servers |
| Never readable | Another User's Chat Messages, `note` or `user` Memory, Vault values, or MCP secrets |
| Write (`space_create_*`, `space_update_*`, `space_delete_*`, `space_*_group_*`, `space_route_to_board`) | Create, update, or delete owned Bots (never self-delete); create Groups and manage members, Grants, or Bot subscriptions (`Manage`); create/update/delete Boards (`Manage` / owner) or route notes and Tasks to Boards (`Post`) |
| Out of bounds | `manage_bots`, Bot sharing Grants, folder grants, full access, Computer assignment, enabled Skills, and MCP servers (owner-only) |

Read calls need no Approval; write calls follow [Space management](approvals/product.md#space-management).

## The Bot's picture

A Bot's picture selects a built-in avatar engine (`engine` tag) and its parameters. Built-in engines are `dice` (default, persisted random color and d20 result), `grokbot`, `cat_ears`, `cat_coats`, and `pixel_guild` (sixteen `32×32` pixel companions in outfit `a` or `b`).

Named pictures validate against their engine and persist so renames keep them. Owners MAY switch avatar series or parameters in Bot details; other Users read the picture ([design-system.md](../client/design-system.md) owns palette, chrome, and engines).

## Moving a Bot

[Computer](../computer/product.md#assigning-a-computer) owns move eligibility across Hosted, Local, and SSH Computers. Moving changes the Bot's Home Computer while keeping memory, Chats, and delivered Files, starting in its directory on the new Computer while undelivered files stay behind.

Moves to a Computer that cannot serve the Bot's access refuse naming what to revoke or turn off first. Otherwise folder grants and full access carry over unchanged.

## Using more than one Computer

- **Computer Grants**: A Bot whose owner granted it another Local or SSH Computer MAY act there without leaving its Home Computer (Hosted Computers are never granted). Multi-Computer schemas and prompt topology appear only while granted Computers are eligible.
- **Targeting**: Shell, file, and Skill script tools accept an optional `computer` argument (omitted targets the Home Computer). Values resolve by exact ID or unique eligible name, refusing unknown or ambiguous names before Approval.
- **Multi-Computer tools**: `list_computers` is read-only and asks nothing, reporting Home and granted Computers with kind, live status, capabilities, and read-only state. `transfer_file` (at most 16 MiB) checks both ends and asks once.
- **Home-only tools**: `screenshot`, `screen_act`, and `app_*` stay on the Home Computer and never accept `computer`. Prompts list only static Computer topology so offline laptops do not churn the prompt prefix.
- **SSH prompts**: SSH Home prompts omit host, account, and `neha` commands. They state remote-account rights, no file fence, no Screen, and read-only limits when configured.
- **Cross-Computer pivot**: After outside taint, executing or writing on a Home SSH or granted Local/SSH Computer (not Home Local) asks one-time `cross_computer_pivot` ([Approvals](approvals/product.md#action-approval-matrix)). `transfer_file` ALWAYS asks regardless of taint.

## Instructions

Owners MAY set lasting instructions in Bot details; they apply in every Chat, Group, and Board and use no Memory capacity. Only the owner changes them, and management-tool edits always require a fresh Allow.

## Skills

- **Enabled Skills & specialist tools**: Bots use owner-enabled Skills, and Users MAY invoke one in Chat for that request ([Plugin](../plugin/product.md)); each records owning Bot or Space and source. Skills drive installed software and specialist coding agents such as `pi` or Codex, keeping domain workflows out of fixed Kernel tools.
- **Draft Skills**: Users MAY teach by taking Computer control while the Bot watches passively (keeping actions and screen state, never passwords) or ask to save a multi-step procedure. Drafts cover trigger, prerequisites, steps, checks, approvals, and failure handling; only the owner reviews, edits, and approves them before use.

## The screen

- **Availability & batching**: Worker-backed Hosted Computers expose `screenshot` (recording an image result) and `screen_act`; Local and SSH Computers offer neither ([Computer](../computer/product.md#what-a-bot-can-do)). `screen_act` runs 1–16 ordered click, type (including non-keymap text), key/chord, scroll, or wait steps relative to the last screenshot, stopping at first failure.
- **Approvals & handover**: Hosted screen actions run without asking unless an Ask rule matches ([Approvals](approvals/product.md)). `request_takeover` posts a Control request with a one-sentence summary; the Run waits until control finishes or the User chooses Not now.
- **Security boundary**: Screens belong to the Computer, not a User; Bots sharing one Computer share its machine user and Screen.

## Access

Only the owner sets a Bot's Grant in Bot details or [the CLI](../cli/product.md) (`neha bot share` / `neha bot unshare`).

| Mode | Who MAY use the Bot |
| --- | --- |
| `owner_only` | The Bot's owner alone (default) |
| `everyone` | Every Member of the Space |
| `named` | The Space Users the owner names |

- **Isolated Chats**: Allowed Users see the Bot in their roster with their own Chat. While granted, the owner cannot read it, answer its Approvals, or stop its Runs.
- **Revocation**: Blocks new Messages, leaves Chat history readable as unavailable, keeps Group Grants intact, and lets Acting User or owner stop active Runs. Re-granting restores the same Chat.
- **Machine risk**: On Local or SSH Computers, the client warns at Grant change that allowed Users act and approve Actions on that machine. Nothing in the Record limits sharing, and owners MAY revoke access anytime.

## Working

A Bot runs one main Run at a time (`working`, `waiting`, or `done`) while [Subagents](subagent/product.md) work concurrently in child lanes.

- **While working**: New Messages default to `steer`, joining the working Run for the same Conversation, Thread, and Acting User at its next Step. Choosing `queue` (in Settings or per Message) or sending from another Thread or Group User queues a new Run.
- **While waiting**: New Messages queue behind active Runs (showing queue depth) unless settling an open [Question](#questions).
- **Failures & limits**: Failed or limit-stopped Runs end without reading pending steers, leaving those Messages in the Conversation and posting an error.
- **Stopping**: Only the Acting User MAY stop an ordinary Run; Board Runs follow [Board](../board/product.md#blocked-work).
- **Screen waits**: Runs waiting on Screen control or a Control request resume on control release or decline. Accepted Control requests stay visible until claimed; Not now withdraws them.
- **Group subscriptions & Handoffs**: Per-Group subscriptions (`mentions` default, or `new_threads` allowing silent success with no Message or Notification) are set by Group `Manage` Users ([Group](../messaging/group/product.md#who-answers)). Group or Board Handoffs address a member Bot (including self, never outside Bots or Users) under [Board Handoff bounds](../board/product.md#handoffs).
- **Pages**: Bots author Pages via shell CLI ([Library](../library/product.md#pages)) under shell approval and write-fence rules. Pages belong to the Acting User and default to Group or Board access when created there.

## Plan

A Bot MAY keep a flat Plan per Run: at most 32 entries of ≤ 200 UTF-8 bytes (`pending`, `doing`, or `done`). Every write replaces the whole list, empty clears, and out-of-bounds writes change nothing. Short requests MAY omit a Plan; it shows while working, never outlives its Run, and is not a Task.

## Questions

- **Card & audience**: Posts one `question` Card with text, optional 2–6 choices, and optional supporting text in the Run's Chat, Group, or Board Thread. Chats accept only the Acting User; Groups and Boards accept any `Post` or `Manage` User.
- **Answering & Skip**: Answers pick an option, free text, or both (recording one User Message); Skip returns `skipped` with no Message. Any authorized Message settles the open Question instead of queuing, recording even if resumption fails.
- **Concurrency & expiry**: At most one pending Question per Run without affecting other Runs. Unattended expiry follows [Approvals](approvals/product.md#expiry-and-cancellation) (Board Task Questions never expire unattended), writing no Message, returning `expired`, and continuing.

```mermaid
stateDiagram-v2
    [*] --> waiting
    waiting --> answered: Authorized User answers
    waiting --> skipped: Authorized User chooses Skip
    waiting --> expired: Unattended request expires
    waiting --> canceled: Run or request ends
    answered --> [*]
    skipped --> [*]
    expired --> [*]
    canceled --> [*]
```

## Credentials

- **Structured request**: A Credential request Card names a built-in template (`secret`, `ssh`, `login`, `database`) or custom schema fields, optional non-secret defaults, and purpose, flagging the Bot's roster row.
- **User choices**: The Acting User MAY save a new Vault entry, save a one-off credential for that Run alone, grant an existing entry (persistent or one-Run), or decline. Save or grant resumes the Run; decline lets the Bot continue without the entry rather than failing the Run.
- **Expiry & secrecy**: Unattended expiry follows [Approvals](approvals/product.md#expiry-and-cancellation), saving nothing and resuming with `expired`. Secret values go to [Vault](../vault/product.md) and never enter Chat, Record, or Bot context; non-secret metadata stays readable while the Bot MAY use the entry.

## Deleting a Bot

- **Removed**: Owner-only; removes Chats, memory, and details, ends Screen sessions, stops queued, running, and waiting Runs, and ends their Approvals. Owner-owned Pages it authored delete with shares revoked.
- **Retained**: Group and Board Messages keep a deleted-Bot label, Group and Board Files stay, Chat Files turn invisible, and Computer files stay untouched. Other Users' Pages authored via the shared Bot become archived read-only keeping their access.

## Templates

The owner MAY share a Bot as a Space template link admitting any Space User to add a copy.

| A copy carries | A copy leaves behind |
| --- | --- |
| Name, picture, and instructions | Notes and `user`, `group`, and `board` entries |
| Active `owner` Guidelines | Chats and Automations |
| Bot-authored Skills | Computer and credentials |

## Gaps

- Space management tools do not yet manage or route to Boards (`space_list_boards`, `space_read_board`, `space_create_board`, `space_update_board`, `space_delete_board`, `space_route_to_board`), attach Skills, or attach MCP servers.
- The Bot details panel does not show pending Approvals yet.
- Sharing a Bot template across Spaces is not yet specified.
- A Bot's picture cannot be an uploaded or generated image.
