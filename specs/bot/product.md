# Bot

## Authority

Owned by bot; [design.md](design.md) states technical boundaries. Depends on [Computer](../computer/product.md#what-a-bot-can-do), [Messaging](../messaging/product.md), [Space](../space/product.md), [Model](../model/product.md), [Vault](../vault/product.md), [Plugin](../plugin/product.md), and [Board](../board/product.md#blocked-work).

Sub-topics own [Approvals](approvals/product.md), [Memory](memory/product.md), [Subagents](subagent/product.md), and [Automations](automation/product.md). [Client](../client/product.md#bots), [Library](../library/product.md#pages), and [Group](../messaging/group/product.md#who-answers) own chrome, Pages, and Group routing.

## Laws

1. A Bot has exactly one owner.
2. A Bot's memory belongs to the Bot and moves with it across Computers.
3. A new Bot starts on its owner's Default Computer unless its owner names another Computer they own.
4. Actions a Bot takes for another User run under that User's authority, never the owner's.
5. Sending a Message MUST NOT stop a Run in progress; only Stop ends an active Run.

## Creating a Bot

- **Creation**: New Bot requires a connected Provider and default Model; first-run setup asks for a Provider, never a Bot name. Creation takes name and optional persisted picture, places the Bot on an owned Computer, and opens its Chat.
- **First Bot & Models**: Unless disabled in [Space](../space/product.md), Space offers `Neha` once per User even before a Provider exists (falling back to Local Computer); deletion never re-triggers it. Without a default Model, New Bot hides while Bots with own Models run ([Model](../model/product.md)); only private Bots (`owner_only`, no Group/shared Board) MAY use Personal Models.

## Primary Bot

Only an owned Bot MAY be Primary Bot (never shared, unreadable to others); owners switch it in Bot details or [CLI](../cli/product.md). Deleting it falls back to the first owned Bot with no Event, and no control empties it while owning a Bot.

## Space management

- **Toggle & read**: `manage_bots` defaults off (on for initial `Neha`, off for tool-created Bots), toggled only by the owner; tools appear only for the owner, and Skills add no authority. Reads owner's Bot, Computer, Group, Board, Model, Skill, and MCP metadata unasked; MUST NEVER read other Users' Chats, `note`/`user` Memory, Vault values, or MCP secrets.
- **Writes**: Manages owned Bots (never self-delete), Groups (`Manage`), Boards (`Manage`/owner), and Board routing (`Post`) per [Space management](approvals/product.md#space-management). `manage_bots`, Bot Grants, folder grants, full access, Computer assignment, Skills, and MCP servers remain owner-only.
- **Cross-Board tools**: `space_list_boards` and `space_read_board` project Board metadata, Task counts with blocked, claimants, Canvas summaries, Tasks, and recent Outputs; never Chats or Memory. `space_create_board`, `space_update_board`, `space_delete_board` (Owner only), and `space_route_to_board` create, change, delete, or route.

## Picture, instructions, and Computers

- **Picture & instructions**: Pictures validate against built-in avatar engines and persist across renames ([design-system.md](../client/design-system.md)). Owner-only lasting instructions apply across Conversations outside Memory capacity; management edits always ask fresh Approval.

### Moving a Bot

Moving follows [Computer eligibility](../computer/product.md#assigning-a-computer), keeping memory, Chats, and delivered Files while undelivered Workspace files stay behind. Incompatible moves refuse naming what to revoke first; otherwise folder grants and full access carry over.

### Multi-Computer work

Owners MAY grant a Bot another Local or SSH Computer (never Hosted); targets resolve by ID or unique eligible name before Approval. Screen and app control stay on Home Computer, transfers (≤ 16 MiB) and post-taint pivots follow [Approvals](approvals/product.md#action-approval-matrix), and SSH Home prompts omit host/account details while stating remote limits.

## Skills

Bots use owner-enabled and User-invoked Skills ([Plugin](../plugin/product.md)) to drive software and specialist agents without growing Kernel tools. Users MAY teach passively under Computer control (never recording passwords) or save draft Skills; only the owner approves drafts.

## Access

Only the owner sets a Bot's Grant (`owner_only` default, `everyone`, or `named`) in Bot details or [CLI](../cli/product.md).

- **Isolation & revocation**: Allowed Users get isolated Chats the owner cannot read, approve, or stop while granted. Revoking blocks Messages, keeps history unavailable-readable, preserves Group Grants, and lets Acting User or owner stop Runs (re-grant restores Chat; Local/SSH warns of machine risk).

## Working

A Bot runs one main Run at a time (`working`, `waiting`, or `done`) while [Subagents](subagent/product.md) work in child lanes. Only Acting User stops ordinary Runs ([Board](../board/product.md#blocked-work) owns Board Runs).

- **Steer vs queue**: Messages default to `steer` into a working Run for the same Conversation, Thread, and Acting User at its next Step. Choosing `queue`, another Thread or User, or sending while waiting queues instead unless settling an open [Question](#questions); failed Runs leave steers unread.
- **Screen & Plans**: Hosted Screen control and Control requests resume on release or decline; Bots sharing a Computer share its user and Screen. Optional per-Run Plans hold ≤ 32 entries (≤ 200 UTF-8 bytes; `pending`, `doing`, `done`), replace atomically, and never outlive their Run.

## Questions

- **Card & settlement**: Posts one `question` Card (text, optional 2–6 choices, optional context); Chats accept only Acting User while Groups/Boards accept any `Post`/`Manage` User. Answers record one User Message, Skip returns `skipped` with no Message, and any authorized Message settles the Question instead of queuing.
- **Limits & expiry**: At most one pending Question per Run. Unattended expiry follows [Approvals](approvals/product.md#expiry-and-cancellation) (Board Task Questions never expire unattended), writing no Message and continuing with `expired`.

## Credentials

A Credential request Card names a template or custom schema, optional non-secret defaults, and purpose, flagging the roster row. Acting User MAY save a new or one-off entry, grant an existing entry (persistent or one-Run), or decline without failing the Run. Unattended expiry saves nothing and resumes with `expired` ([Vault](../vault/product.md)).

## Deletion and Templates

- **Deletion**: Owner-only; removes Chats, memory, details, Screen sessions, active/waiting/queued Runs, Approvals, and owner-owned Pages. Group/Board Messages keep a deleted-Bot label, their Files stay, Chat Files turn invisible, Computer files stay untouched, and other Users' Pages archive read-only.
- **Templates**: Owners MAY share a Space template link; copies carry name, picture, instructions, active `owner` Guidelines, and Bot-authored Skills. Notes, non-`owner` Memory, Chats, Automations, Computers, and credentials stay behind.

## Gaps

- Space management tools do not yet manage or route to Boards (`space_list_boards`, `space_read_board`, `space_create_board`, `space_update_board`, `space_delete_board`, `space_route_to_board`), attach Skills, or attach MCP servers.
- The Bot details panel does not show pending Approvals yet.
- Sharing a Bot template across Spaces is not yet specified.
- A Bot's picture cannot be an uploaded or generated image.
