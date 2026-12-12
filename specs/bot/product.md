# Bot

## Authority

Owned by bot. A Bot depends on [Computer](../computer/product.md) for where it lives, on [Chat](../messaging/chat/product.md) for its conversation with its owner, and on [Space](../space/product.md) for the Users it can be shared with.

## Laws

1. A Bot has exactly one owner.
2. A Bot's memory is its own and goes where the Bot goes.
3. A new Bot starts on its owner's Default Computer. Its owner can create it on another Computer they own instead.

## Creating a Bot

A Space with a Provider and a default Model offers New Bot in its roster.

A User creates a Bot with a name and, when they choose, a picture; without a chosen picture the Space assigns a persisted default using the `dice` engine. The Bot starts on its owner's Default Computer unless the owner names another Computer they own, and its Chat with the owner opens.

A Space offers a joining User a Bot named Neha on their Default Computer, with its own Chat and following the Space's default Model, unless the Space turned First Bot off; [Space settings](../space/product.md#settings) covers the switch. The offer happens even before any Provider or default Model exists, so first-run onboarding happens inside Neha's Chat.

A User who receives no Bot can create one from the roster once a default Model exists. First-run setup asks for a Provider; it never asks the User to name the first Bot.

The Space offers the same Bot to a User who has no Primary Bot on their next connection (and again if a Provider write later finds no prior offer). It offers one Bot per User: a User who deletes it receives no other.

A Space without a default Model has no New Bot in its roster: a Bot made there would follow that default. Its setup asks for a Provider first. A Bot with a Model of its own still runs.

The owner gives the Bot its instructions in its details, and its Guidelines in that Chat.

A Bot works once its Model is connected and can call tools.

## Primary Bot

A User's Primary Bot is the Bot they open first, chosen from the Bots they own. The choice is the User's own: no other User reads it, and a shared Bot is never it.

The Bot the Space offers is the User's first Primary Bot. The owner MAY choose another Bot they own on the details panel, from the Bot's row, or with [the CLI](../cli/product.md#primary-bot), and the choice replaces the earlier one. No control empties the slot while the User owns a Bot.

Deleting the Primary Bot drops the pointer, and the first Bot the User owns becomes the Primary Bot with no new Event. The Space offers the initial Bot once per User, so a User who deletes it receives no other.

The roster pins the Primary Bot first, the client opens its Chat when it has no other target, and a CLI command that names no Bot uses it. [Client](../client/product.md#the-chat-list) and [CLI](../cli/product.md#chat) cover each surface.

## Managing Bots, Groups, and Boards

A Bot has a `manage_bots` capability. It is off by default, the initial Neha Bot starts with it on, and a Bot created by a management tool starts with it off. Only the Bot's owner MAY change it with `neha bot set <bot> --manage-bots on|off`.

The capability applies only when the Run's Acting User is the Bot's owner. A shared Bot exposes no management tool when it works for another User. A Skill adds no authority and cannot turn this capability on.

The Space offers these tools only for a Run that passes both conditions:

| Tool | Kind | What it exposes or changes |
| --- | --- | --- |
| `space_list_bots` | Read | Metadata for the owner's Bots: identity, name, owner, Primary and management flags, Computer and online state, Model, thinking, instructions, access, enabled Skills and MCP servers, and Run status |
| `space_list_computers` | Read | The owner's Computers and their online state |
| `space_list_groups` | Read | Groups the owner MAY read, with members, roles, and Bot subscriptions |
| `space_list_boards` | Read | Active and archived Boards the owner MAY read, with Task counts, blocked counts, and claimants |
| `space_read_board` | Read | One readable Board's Canvas summary, Tasks, and recent Outputs |
| `space_list_capabilities` | Read | Available Models, enabled Skills, and MCP servers |
| `space_create_bot` | Write | Creates an owned Bot on the Default Computer, or on a Computer the owner names, with `manage_bots` off |
| `space_update_bot` | Write | Changes an owned Bot's name, Model, thinking level, or instructions |
| `space_delete_bot` | Write | Deletes an owned Bot other than the Bot running the call |
| `space_create_group` | Write | Creates a Group with initial Users and Bots |
| `space_add_group_member` | Write | Adds a User or Bot to a Group the owner manages |
| `space_remove_group_member` | Write | Removes a User or Bot from a Group the owner manages |
| `space_set_group_grant` | Write | Sets a User, Bot, or Everyone role in a Group the owner manages |
| `space_revoke_group_grant` | Write | Revokes a User, Bot, or Everyone role in a Group the owner manages |
| `space_subscribe_group_bot` | Write | Sets a Group Bot's `mentions` or `new_threads` subscription |
| `space_create_board` | Write | Creates a solo or shared Board with optional initial Bots, Canvas, and Tasks |
| `space_update_board` | Write | Changes a Board's name, claimants, Grants, or archive state where the owner has `Manage` |
| `space_delete_board` | Write | Deletes a Board owned by the Acting User |
| `space_route_to_board` | Write | Routes a note into a Board's Canvas or creates a Task on a Board where the owner has `Post` |

The read tools need no Approval. They never return another User's private Chat Messages or private `note` and `user` Memory. A Bot's instructions and Boards the owner MAY read are permitted.

Every write uses the ordinary Approval gate on Hosted, Local, and SSH Computers. The card names the Bot, Group, or Board and the intended change. A Deny rejects that one action and writes no management event; the Run continues.

In an attended private Chat, a clean Run's reversible management writes run without asking:

- Creating a Bot, Group, or solo Board, or subscribing or managing the owner's Bots.
- Changing a Bot's name, Model, or thinking level.
- Archiving an owned Board or routing a note or Task to a Board.

A tainted Run MUST review Space management writes—including creating, archiving, or routing to a Board—before they run, using Auto review when configured or raising a Review card.

In an attended Group or Board, every management write asks unless a lasting Allow rule the User wrote already covers it. In a Run the User did not start, every management write asks, or lets a configured Auto review judge a routine one.

These management writes always require a fresh single Allow, and the Space refuses a lasting answer for them:

- Deleting a Bot or Board.
- Changing a Bot's instructions.
- Changing a Group or Board Grant, or adding or removing another User on a Group or Board.

A card an Ask rule raises MAY offer Always allow, which covers later calls of that management tool; an Approval in a Group or Board still cannot create a lasting Approval rule.

No management tool changes `manage_bots`, Bot Access, file access, a Computer, enabled Skills, or MCP servers. The owner changes those settings directly. This boundary prevents a Bot from granting itself or a new Bot management authority.

The system prompt adds a short management guide only when the Run offers these tools. It states that writes ask for Approval and that the tools expose no private Chat or Memory content.

## The Bot's picture

A Bot's picture selects one built-in avatar engine and that engine's parameters, recorded under its `engine` tag. Neha's built-in default engine is `dice`: one of eleven named die colors and a d20 result from 1 through 20. Additional built-in avatar series MAY be added as new engine variants without changing how Bots or conversations store pictures.

A create that names a picture validates it against its engine's rules and keeps it with the Bot. A create that names no picture gets a persisted default from the Space using the `dice` engine (a random colour and d20 result), so the picture stays fixed if the Bot is renamed.

The owner MAY change the Bot's picture (including switching avatar series when more than one is available) from the details panel. Other Users read the picture. [Client](../client/design-system.md) owns the shared palette, shell chrome, and built-in engines.

## The Bot's details panel

A Bot has a details panel that the Chat header opens. The panel has seven tabs: Activity, Computer, Vault, Info, Rules & memory, Library, and Automations. It shows the Bot's name, picture, Computer, Grant (shown as Access), Model, Skills, MCP servers, Approval rules, memory, current work, Automations, Library, and Vault entries; [Client](../client/product.md#bots) owns how it shows them.

The owner edits the Bot's name, picture, Computer, Grant, and Model, and other Users read them. The owner views and changes the Memory entries there; another User adds, edits, and removes the entries that User MAY clear. [Client](../client/product.md#memory) owns the panel.

The owner also sets the Bot as their Primary Bot there; [Primary Bot](#primary-bot) owns the slot and what it changes.

| Field | What it holds | Who changes it |
| --- | --- | --- |
| Name | The Bot's name | The owner, on the panel or with `neha bot rename` |
| Picture | The Bot's picture: the chosen avatar engine and its parameters (defaulting to `dice` colour and d20 result), or the name-derived default when absent | The owner, on the panel |
| Computer | The Hosted, Local, or SSH Computer it lives on | The owner, on the panel or with `neha bot move` |
| Access | The Bot's Grant: the owner alone, every User of the Space, or named Users MAY use it | The owner |
| Model | The Model it thinks with and its thinking level; the Space's default unless the owner chooses | The owner; an Admin sets the Space's default |
| Memory | The Guidelines (`rule`) and Notes (`note`) it keeps, and the room each kind has left | The Bot writes its Notes; a User's words start a Guideline; a User MAY also save a `rule` or `note` from the panel or CLI, and the owner clears any entry |

The Computer tab shows what the Bot can reach on its Computer: the granted folders and full access. The Rules & memory tab shows the Ask and Allow rules and the Memory entries. [Computer](../computer/product.md#what-a-bot-can-do) owns folders and full access, [asking before an action](#asking-before-an-action) owns Approval rules, and [memory](#memory) owns Memory entries.

The owner chooses the Bot's Model and thinking level, and clears each back to the Space's default. Only a private Bot (`owner_only` access, in no Group, and on no shared Board) MAY choose a Personal Model.

A clear and a choice for the same field in one change are refused, so the result never depends on their order. [Model](../model/product.md) covers connecting Providers and choosing a Model.

A change to the Bot's Model or its thinking level is checked against the Model the Bot would use: the Space refuses a combination the Model cannot serve and names the reset that fixes it.

A Bot whose Model is gone keeps that choice, shown as unavailable, until its owner chooses another Model; its next Run fails and says so. A clear back to the Space's default leaves it without one when the Space has none.

## Moving a Bot

[Computer](../computer/product.md#assigning-a-computer) covers who can move a Bot and where. Its memory, its Chats, and the Files it delivered stay with it, and it starts in its own directory inside the new Computer's Workspace. Work it did not deliver stays on the old Computer.

A move to a Computer that does not serve the access the Bot carries is refused, and the refusal names what to revoke or turn off first. A Bot that moves keeps its grants and its full access, and they mean the same on the new Computer.

## Pages

A Bot authors Pages in the Chat, Group, or Board Thread it works in through its shell CLI. The Page's owner is the User the run acts for, and the Bot remains its only author. A Page created in a Group defaults to Group access, and one created in a Board defaults to Board access.

[Library](../library/product.md#pages) owns creation, versions, sharing, and deletion, and [CLI](../cli/product.md#pages) owns the commands.

A Page save is a shell action, so it waits on the shell approval and follows the Computer's write fence like any other shell command. It has no separate approval.

## Library

The Library tab lists the Pages the Bot authored and the Files it delivered, as the caller can read them. [Library](../library/product.md#library-view) owns its rows, filters, pins, and states.

A Page shared to a User who cannot use the Bot stays reachable from its Page Card, but not from this Bot's Library.

## Instructions

The owner MAY set the Bot's instructions in its details. The instructions apply in every Chat, Group, and Board, carry no Memory capacity, and only the owner changes them. A management tool that changes them asks for a fresh Allow each time.

## Memory

A Bot's Memory is a small cache over the immutable record: it holds lasting instructions and cross-conversation facts while full conversation wording stays searchable in [History](#history).

Each Memory entry is one of two kinds: a Guideline or a Note.

| Kind | What it is | What starts it |
| --- | --- | --- |
| Guideline (`rule`) | A lasting instruction | A User's words, never the Bot on its own |
| Note (`note`) | What the Bot noticed, kept as data | The Bot acting for a User, with its memory tool or a client save |

A Bot's Note write MUST NOT replace or remove a User's Guideline. A User's Guideline write MAY replace a Note to promote it.

Neha runs no per-turn background extraction and no offline dreaming pass. Memory changes only through explicit conversation writes, client saves, or a clean Run's pre-compaction Note flush.

The Chat, Group, or Board decides the scope: the owner's own Chat keeps an owner entry, another User's Chat keeps a user entry, a Group keeps a group entry, and a Board keeps a board entry.

| Scope | Applies in | Who reads it | Who clears it |
| --- | --- | --- | --- |
| Owner | The owner's own Chat | The owner | The owner |
| User | One other User's Chat | That User | That User, and the owner |
| Group | The Group where it was learned | Every User with Group `Read` | Its author, and the owner |
| Board | The Board where it was learned | Every User with Board `Read` | Its author, and the owner |

When a User asks a Bot to remember something, it keeps the entry at the scope of that Chat, Group, or Board. A User can ask what the Bot remembers. The Bot answers from the entries that apply to that request, and it deletes an entry when the User who can clear it asks.

The owner can audit every entry's scope, author, and source without reading a User entry's content. A User sees and clears the entries that are theirs, including the Notes (`note`) the Bot wrote while acting for that User.

The Bot merges or removes its own Notes (`note`). In a Group or Board, that includes a Note another member's turn wrote when the Acting User MAY post.

Each `(Bot, scope, scope_id)` holds at most 4 KiB of Guideline (`rule`) text and 16 KiB of Note (`note`) text, counted in UTF-8 bytes, because one request injects one scope.

A write that passes a limit changes nothing, and the Bot says that its memory is full. A write that makes room clears or changes entries in the same request, and the request changes everything or nothing.

The memory tool refuses to keep a private-key block or a high-confidence API-key prefix, and tells the Bot to save the value in the Vault. A User's own save from a client is not refused.

A clean Run's memory write needs no Approval, and no Ask or Allow rule covers it.

A template copy carries the Bot's instructions and `owner` Guidelines that still apply, and no `note`, `user`, `group`, or `board` entry.

Memory has no on or off switch.

As a Chat, Group, or Board Thread grows past what the Model can hold, the Bot summarizes its older parts. The Bot MAY search and read those parts; [History](#history) covers it. Guidelines live in memory and stay, and a Run that read external tool output or a Subagent delivery carrying it writes no silent compaction Notes.

## History

A Bot MAY consult the history of the conversation it works in: the current Chat, or the Group or Board across its Threads. It MAY also read back the original text of a tool result the Run recorded. Such a read changes nothing on the Computer and needs no Approval.

The record keeps every Message, including the ones a summary replaces in the context. A Bot MAY read that earlier text, exact wording and all.

A Chat's history stays in that Chat. A Group's or Board's history stays in that Group or Board, and a Bot MAY search every Thread of it. Another Chat, Group, or Board, the Vault, and another Bot's Memory stay unreadable.

| Lookup | In a Group or Board | In a Chat |
| --- | --- | --- |
| With search words, a Thread, or an author | Matching Messages from that Thread or any Thread | Matching Messages of that Chat |
| With no search words, no Thread, and no author | The Group's or Board's recent Threads, most recently active first | The Chat's recent Messages |

A Group or Board call rechecks that the Acting User still reads that Group or Board. After that User is removed, the call reads nothing and fails closed.

A read stops at the Messages the record held when its Run started. Messages recorded later stay outside the Run's view.

A call's answer is part of the record, so a restart returns the recorded answer instead of reading again. A User reads the same Messages with [Search](../messaging/search/product.md) and [the CLI](../cli/product.md#chat), and these tools change neither.

## Skills

A Bot uses the skills its owner enables for it, and a User can name one in a Chat to use it for that request. [Plugin](../plugin/product.md) covers adding and installing skills.

A skill's entry records the Bot or Space it belongs to and where it came from.

A User teaches a Bot a task by showing it once: the User takes control of the Bot's Computer and does the task while the Bot watches and does not act. The record keeps what the User did and what was on the screen, and never keeps what the User typed as a password.

The Bot then writes a draft skill: when to use it, what it needs, its steps, how to check the result, when to ask first, and what to do on failure. The owner reviews, changes, and approves it before the Bot uses it.

After a task with several steps, a User can ask the Bot to save the process as a skill; it becomes a draft the same way. On a Bot shared with other Users, a draft caused by one of them waits for the owner.

Skills are how a Bot drives specialist tools and coding agents on its Computer, such as `pi` or Codex. Domain workflows—including git worktree isolation, session resumption, and verification loops—live in Skills rather than fixed Kernel tools.

## The screen

A Bot on a worker-backed Hosted Computer has a screen of its own, and the built-in `screenshot` and `screen_act` tools work it. `screenshot` returns a picture; `screen_act` batches click, type, key, scroll, and wait actions in order. A Bot types text its keyboard map cannot produce and presses one key or a chord.

A coordinate names a point in the last screenshot's picture. A call runs one to sixteen actions and stops at the first failure. A screenshot is an action result the record keeps like any other.

A Hosted Computer runs screen actions without asking. An Ask rule the User sets for a screen tool makes that tool wait; Allow runs that action once, and Always allow covers later actions of that tool.

A Bot can ask its Acting User to take control with `request_takeover`, naming the User's task in one sentence. The run waits for them: Take control gives the User the keyboard and mouse until I'm done, and Not now continues the run without them.

## Messages to other Bots

In a Group or Board Thread, a Bot MAY send an ordinary addressed Message to another Bot member through its run token's Message endpoint. The Space queues the target Bot for the same Acting User.

The source Bot MAY then end its stage silently; the Space does not stop the source Run for it.

The send is available in a Group or Board Thread. It can address the source Bot, but not a Bot outside that Group or Board, or a User. The chain it forms follows the limits [Board](../board/product.md#handoffs) states.

A Bot's screen belongs to its Computer, not to the User: another Bot on the same Computer shares its machine user and can reach its display. The Computer is the security boundary; the screen card governs the actions the record shows, not the machine user's reach.

A Local or SSH Computer offers the Bot no screen tool. [Computer](../computer/product.md#what-a-bot-can-do) covers the screen a Bot operates.

## Access

Who MAY use a Bot is a Grant its owner gives in one of three modes, and `owner_only` is the default.

| Mode | Who MAY use the Bot |
| --- | --- |
| `owner_only` | The Bot's owner alone |
| `everyone` | Every User of the Space |
| `named` | The Users the owner names |

Only the owner changes the Grant, on the Bot's details panel or with `neha bot share` and `neha bot unshare`; [CLI](../cli/product.md#sharing-a-bot) owns the commands. No other User changes it.

An allowed User sees the Bot in the roster and opens a Chat with it. That Chat is the User's own: the owner cannot read it, answer its Approvals, or stop its Runs. [Chat](../messaging/chat/product.md#opening-a-chat) owns the Chat.

A User who is not allowed opens no Chat with the Bot, and a Chat that User already had stays readable and takes no Message; [Chat](../messaging/chat/product.md#opening-a-chat) owns it. In a Group, Group Grants decide whether that User sees the Bot's Messages and live work.

The owner takes the Grant away by setting the mode back to `owner_only` or by naming fewer Users. That User can no longer send to the Bot or start its work, and their Chat says that it is no longer available; Group visibility follows Group Grants.

The record keeps the Chat and the Group history. A Grant that comes back returns the same Chat.

Losing a global Bot Grant alone does not change a Group Grant or remove the Bot from a Group. Group Grants decide whether the Bot stays and whether its work continues.

Taking the Grant away leaves no Run acting with nobody able to stop it: the User it acts for MAY stop it, and the Bot's owner MAY stop it once the Grant no longer covers that User.

When the Bot's Computer is a Local or SSH Computer, the client states the machine risk where the owner changes its Grant: an allowed User makes the Bot act on that machine and approves those actions themselves. Nothing in the record limits that sharing, and the owner withdraws it at any time.

## Group subscriptions

A Bot has one subscription in each Group: `mentions`, the default, or `new_threads`. `mentions` answers an address, a Reply to that Bot, or a Handoff. `new_threads` also answers an unaddressed new top-level Message.

A User with Group `Manage` changes the subscription for that Group. The Bot has no global Group response mode, and Chat routing is unchanged.

In `new_threads`, a Bot MAY finish without a Message. A silent success writes no empty Message and starts no Notification or unread state.

## Working

A Bot's work is in progress, waiting, or done. While it is in progress, a User can add to it or queue another request by sending a Message, and can stop it with Stop.

A Bot works on one request at a time. While it works, a new Message joins that request at its next step: the Bot reads it and carries on with the same work.

A User can choose to queue a new request instead, in Settings or for one Message; a queued request starts after the Bot's current work. Sending never stops work in progress: only Stop does.

A request that fails or reaches its Action or wall-clock limit ends without reading a Message that was steering it. The Message stays in the Chat, and sending it again starts new work.

While a request waits for an answer, a new Message queues behind the Bot's active requests. The Chat shows how many requests are ahead of it.

In a Group, a new Message in the same Thread steers the Bot's working Request for the same Acting User; one from another User queues behind it. Sending never stops a Request. Only the Acting User MAY stop an ordinary Request; Board Runs follow [Board](../board/product.md#blocked-work).

A Message that answers an open Question follows [Questions](#questions) instead.

A run that waits for a User's screen control or Control request answer is waiting, and the Chat says why. It resumes from the record when the screen is given back or the User declines. An accepted Control request stays on its Card until the User holds the screen, and Not now withdraws it.

When work fails, the Bot says so as a Message, and the work is done.

A Bot asks for information, a decision, or an approval in the Chat, Group, or Board Thread where the request was made.

## Subagents

A Bot MAY spawn a Subagent from a Run in a Chat, a Group Thread, or a Board Task Thread. A Subagent is a child session the Bot delegates to; it works concurrently in an isolated context while keeping the parent Conversation calm and responsive.

When a Board Task Run spawns a Subagent, the Task stays `claimed` until all of its Subagents finish and deliver their results to the parent Run. Stopping or canceling that Task stops its active Subagents.

A Subagent acts for the same Bot and Acting User and inherits their authority. It has no identity, Chat, Memory, or roster entry of its own, and the User does not talk to it. The parent Bot is the only voice the User hears.

A Subagent works in an isolated context: it starts with only the delegated request. It MAY read the parent conversation's history under the parent Run's boundary.

The parent Bot MAY continue a Subagent with `subagent_send`. The follow-up joins the Subagent's next turn; a working Subagent finishes its current Run first. The Subagent reads its earlier answers, so a follow-up continues the same work without handing it the Chat.

It MAY read a File the Chat, Group, or Board holds. It cannot post a Message, File, or Page, hand work to another Bot, ask the User, request Screen control, write Memory or Automations, manage Bots, or use the screen tools. It writes deliverables to the shared Workspace and names their paths in its answer.

A Subagent's answer is returned to the parent Bot, never posted to the Chat. A finished Subagent wakes the parent once.

When several finish before the parent's next turn, the parent reads them together, and the parent decides what the User sees. A Chat or Group Subagent Run is an [Unattended Run](../../CONTEXT.md), so its Approval expires after the unattended-request period; a Board Task Subagent follows the Board Task's no-unattended-expiry rule.

A Bot MAY run up to 4 Subagents at once. A spawn over the limit waits in the queue. A Subagent MUST NOT spawn another.

A Subagent Run has a 30-minute wall-clock limit and a 100-Action limit, whichever is stricter than the Space's global Run limits. A Chat, Group, or Board Task Thread MAY deliver Subagent results automatically up to 8 times between two User Messages, or per Task Run until a User Message resets the count.

Stop on a Chat or Group stops the main Run only; stopping or canceling a Board Task stops its active Subagents. The parent Bot MAY stop one Subagent; the Subagent's Run ends and the parent stays responsive.

## Plan

A Bot MAY keep a Plan for a Run: a flat list of lines, each naming a piece of the request's work. Each entry is `pending`, `doing`, or `done`. A short request MAY have no Plan.

Every write replaces the whole Plan, and an empty list clears it. The Chat shows the Plan's progress while the Run works.

A Plan holds at most 32 entries of at most 200 bytes of title text each. A write that passes a bound changes nothing.

A Plan belongs to one Run and does not outlive it. It is not a Task.

## Asking before an action

A Bot does what it was asked without asking. It asks before an action that goes beyond the request, an action the User said to ask about, an action the Computer's owner requires asking for, and an action that its tool asks about by default.

An SSH Computer asks before each action that executes or writes there with the reason `ssh_action`, and a read-only one refuses them. Minimal prompts and Auto review MUST NOT skip that card.

## Using more than one Computer

A Bot whose owner granted it another Local or SSH Computer MAY act there without leaving its Home Computer. A Hosted Computer is never granted. Its tool list then gains an optional `computer` argument on the shell and file tools, and two tools of their own:

| Tool | Kind | What it does |
| --- | --- | --- |
| `list_computers` | Read | The Home and granted Computers with kind, live status, and capabilities, including whether each is read-only; asks nothing |
| `transfer_file` | Write | Copies one file (at most 16 MiB) between two Computers after checking both ends; asks once |

Omit `computer` to act on the Home Computer. A value names an exact id or a name that names exactly one Computer the Run MAY use; an unknown or ambiguous name fails the call before any approval.

Screen and application tools stay with the Home Computer. A granted Local or SSH Computer offers shell, file, skill script, and `transfer_file` tools only; `screenshot`, `screen_act`, and `app_*` never take a `computer` argument.

The system prompt names only the static topology (Home and granted Local or SSH Computers, their ids and kinds). Live online state comes from `list_computers`, so a laptop that closes and opens again does not move the prompt prefix.

The prompt for a Run whose Home Computer is an SSH Computer names no host, account, or `neha` command. It says that commands run with the remote account's own rights, with no file fence and no Screen. A read-only SSH Computer also says that only reads and listings are allowed.

A Bot with no grant keeps exactly the tool schemas, prompt, and behavior it had: the multi-Computer section and parameters appear only while `eligible_granted_computers` is non-empty.

A Run that read outside the target Local or SSH Computer asks a one-time `cross_computer_pivot` card before it executes or writes there; [Computer](../computer/product.md#using-a-bot-on-another-computer) owns the condition and the tools it covers.

It also asks before the first action it runs on a Local Computer, once for each Bot, Acting User, and Local Computer, and before an action a lasting Ask rule names.

A Hosted Computer is the Space's own sandbox. A Bot runs shell, file, screen, and enabled skill-script actions there without asking; only an Ask rule the User sets makes one wait.

An MCP tool that declares itself read-only, or whose name the Space reads as a read, runs without asking. A destructive hint or a write verb in the name still makes it a write.

A read-only call needs no second Auto review once this Run has reached that server through a successful call, even after the Run becomes tainted. A failed or timed-out call leaves the server untrusted, so the next read-only call is reviewed again.

Every other MCP tool asks until the User allows it for good. An Always allow covers that server's tool for every Bot the User owns that has the server enabled.

On a Local Computer, a skill's script asks before its first run for the Acting User and that script, whatever Bot runs it.

In a Chat, only the User the Bot acts for answers the approval. In a Group or Board, any User with `Post` or `Manage` can answer, and Allow covers one action. An Always allow also covers later actions of that kind in a Chat.

A folder grant is the owner's: a User the Bot is shared with allows one action at a time, and only the owner makes the lasting grant it asks about.

On a Local Computer, a read that reaches outside what the Computer lets the Bot read asks when the Computer states that reach. Allow runs it once, Always allow records a read-only folder grant, and Deny rejects it. A read-only grant lets the Bot read and list the folder and never write there.

A read of a user-sensitive path the Computer protects is refused without a card. A full-access Bot and a Computer that reads the whole machine ask nothing for a read.

On a Computer, an Always allow covers the same tool and either a shell command that starts with the approved command's first word or a file path from the approved action's directory, including files below it.

An Always allow covers the one Computer it was answered on. A rule written before Computer Grants existed covers the Bot's Home Computer only, and never a granted Computer.

A read's Always allow covers reading that directory and its folders. For a tool with no command or path, other than `run_skill_script`, it covers every action of that tool.

On a server's tool, an Always allow covers every call of that tool by every Bot the User owns with that server enabled; on a skill's script, that script alone.

A file at the Workspace root makes the covered directory the Workspace root, so relative paths in the Workspace are covered and absolute ones are not.

The first use of a Local Computer asks the machine's owner: Allow covers that Bot on that machine, and Always allow covers every Bot the owner has there. An Approval rule never covers a first use.

An Always allow that would grant a folder is refused when the Bot's Computer serves no grants, and the approval still waits for an answer.

An Ask rule makes the Bot ask before a kind of action, and an Allow rule lets it proceed without asking. Which Approval rule wins, which forms an Approval rule cannot judge, and what an Always allow writes follow [design](design.md#approvals).

An Ask or Allow rule covers an action or a call the Space answers, never a memory write. An Approval rule a User adds about an action the Bot's Computer runs is recorded for each Computer kind; on a Hosted Computer an Ask rule is how the User tightens an action the sandbox runs without asking.

An Approval rule for a call the Space answers itself — a skill's script or an MCP server's tool — belongs to a Bot on either Computer, because that call asks on both.

A User MAY choose Auto review. The Space then asks the configured review Model whether a routine external write serves the User's request.

A review that allows the call runs it and writes no card. A review that asks, fails, times out, or cannot reach a Space Model keeps the card.

Auto review considers an MCP write no lasting Allow covers and a Space management write in an Unattended Run or a tainted Run.

Auto review MUST NOT allow the first use of a Local Computer, app control, a folder Grant, deleting a Bot or Board, or changing a Bot's instructions. It also MUST NOT allow changing a Group or Board Grant, or adding or removing a User on a Group or Board; those always ask.

Auto review with no configured review Model MUST behave as Standard.

A Run is tainted once it reads external untrusted text: external MCP server tool answers, shell output, file reads, skill scripts, screen or app snapshots, or Subagent deliveries carrying them. Because a Space is a trusted circle of Members, reading another Space Member's Message, Group history, or Canvas in a Group or Board does not taint the Run.

The record rebuilds the taint, so a restart never launders a tainted Run.

A tainted Run MUST have an Automation creation or update or a Space management write approved before it runs, in every approval mode. Under Auto review or Minimal prompts a configured review Model judges routine ones, and an allow runs them; any other answer keeps a card.

Standard, and any mode without a usable review Model, MUST raise a Review card for the User. Standard asks the User even when a review Model is configured.

A tainted Run's memory write MUST be reviewed under Auto review with a configured review Model. Under Standard and Minimal prompts it runs without a card.

A tainted Run's MCP call no lasting Allow covers MUST be reviewed under Auto review. Under Minimal prompts, it reaches a configured review Model only in an attended private Chat: an allow runs it, and any other answer keeps a card.

Under Minimal prompts, in a Group, a Board, or an unattended Run, that tainted MCP write MUST keep its human card and MUST NOT reach a review Model. Minimal prompts never turns a mandatory first-call confirmation into an automatic allow.

The review MUST read only the User's original Message, the Bot's name and role, and the call's scrubbed arguments. It MUST NOT read a tool result, a file, or another Message.

Credential-like free text in the arguments MUST be masked before the review reads it: an authorization header's value, a URL's embedded user and password, a private-key block, and a high-confidence API-key prefix. The request MUST wrap the User's Message in a boundary the Message cannot forge.

An Automation review reads the Automation's User-authored prompt as the original request. A deleted Automation whose creator cannot be verified MUST fail closed.

A review that asks about a durable write MUST raise a Review card. Allow runs that one write, and Deny records the refusal as its result.

A Run whose request waits for an answer keeps no place in the queue, so runs already queued behind it go on. A Message sent to the Chat queues a new Run without stopping the waiting Run, unless it answers an open Question.

A Deny rejects that one action. The Bot receives a result saying the User denied it and MUST NOT retry the same action. The run continues, and the Bot MAY take another approach or explain.

A later call in the same run that repeats the denied action is refused without asking again.

A request from a run a User's Message started has no time limit. By default, a request from a run no User started expires after 30 minutes; the Space's Operator sets the period in the Space's configuration. A Board Task's Question, Approval (including a child Subagent's Approval), or Credential request has no unattended-request expiry.

The Bot does not run an expired action. It receives `expired` as that tool call's result, and the run continues. The Bot says that the action expired.

A request also ends when the User leaves the Chat, Group, or Board, the Computer is revoked, or the run is cancelled.

## Questions

A Bot MAY ask a Question within a Run. The Bot writes one Message with a `question` Card in the Chat, Group, or Board Thread where the Run works.

| Part | Rule |
| --- | --- |
| Question | The text the Bot asks |
| Options | Optional; two through six choices |
| Supporting text | Optional |

In a Chat, only the Acting User MAY answer. In a Group or Board, any User with `Post` or `Manage` MAY answer. An answer becomes one User Message in that Chat, Group, or Board Thread.

| Answer | What the Message carries |
| --- | --- |
| One option | The selected option |
| Free text | The typed text |
| One option and free text | Both |

The Card's Send control submits the same answer.

Skip answers `skipped` and writes no Message.

In a Chat, a new Message from the Acting User also answers the open Question instead of queuing a new Run. In a Group or Board Thread, a Message from any User who can answer also settles it.

The answer is recorded even when the Run cannot resume; the resumed Run then fails and says why.

The Bot receives the answer or `skipped`, and the Run continues. The Card shows its answered or skipped state from the Record.

One Run has at most one pending Question. A new Question does not affect a pending Card of another Run.

The request limits in [Asking before an action](#asking-before-an-action) apply to a Question, except a Board Task Question has no unattended-request expiry.

An expired Question writes no answer Message. The Bot receives `expired`, and the Run continues. The Bot says that the Question expired.

```mermaid
stateDiagram-v2
    [*] --> waiting
    waiting --> answered: Authorized User answers
    waiting --> skipped: Authorized User chooses Skip
    waiting --> expired: Unattended request reaches its limit
    waiting --> cancelled: Run or request ends
    answered --> [*]
    skipped --> [*]
    expired --> [*]
    cancelled --> [*]
```

## Actions that ask by default

These actions ask in the standard mode, and an Approval rule never covers them:

- Changing the Bot's instructions, its Ask or Allow rules, its access (who MAY use it or which folders it MAY write), or its Computer.
- Accepting a Bot connection from another owner.
- The first use of a Local Computer.
- The first use of an app on a Computer.
- Paying or spending.
- Typing a saved login or card into a page.

Minimal prompts skips the first use of a Local Computer and of a skill's script only in a private Chat that a User's Message started. It skips neither while the Bot has full access: no file fence remains then.

It never skips the first use of an app or app control, a folder grant, or an Ask rule the User wrote. It keeps the other boundaries and every management write in a Run no User started.

A Group, Board, or unattended Run keeps its first use and first MCP write, and a tainted Run keeps its Automation, Space management, and uncovered MCP writes reviewed.

## Credentials

A Bot can ask the Acting User for a credential, such as an API key, an SSH login, or a database password. The Card appears in the Chat, its Bot's roster row names the wait, and it names what the Bot needs the credential for.

The request names a template, or the fields of a custom entry, and MAY start the Card with non-secret values such as a host or a username.

The User MAY fill the entry's fields and save it, save it for that Run alone, grant an entry they already hold, or decline.

A save or a grant lets the Bot continue, and a one-off entry ends with the Run. A decline lets the Bot continue without the entry, and the Run does not fail.

The request limits in [Asking before an action](#asking-before-an-action) apply to a Credential request.

An expired Credential request saves no value. The Bot receives `expired` as the tool call's result, and the run continues. The Bot says that the request expired.

The secret values go to the Vault and never appear in the Chat, the record, or what the Bot reads. The non-secret values are metadata, and the Bot MAY read them while it MAY use the entry.

[Vault](../vault/product.md) states the entry it becomes, who can use it, and how the owner changes it; [the Vault workspace](../client/product.md#vault) and [the CLI](../cli/product.md#vault) show the entry's metadata.

## Deleting a Bot

The owner deletes a Bot. Its Chats, its memory, and its details go with it. Its screen sessions end.

Its Messages in Groups and Boards stay, showing the Bot's name as deleted. Files the Bot left on its Computer stay where they are.

Deletion stops the Bot's queued, running, and waiting Runs and ends their Approval requests. Pages authored by the Bot for its owner are deleted and unshared; Pages another User owns through the shared Bot become archived read-only and keep their access. Files in private Chats turn invisible; Group and Board Files stay there.

## Automations

An Automation is work a User gives a Bot once, to run when a Schedule comes due or a Watcher's command output or exit code changes. The Bot creates it with its tools when the User asks in a Chat or Group.

### Triggers

| Trigger | What it holds | What a Firing does |
| --- | --- | --- |
| Schedule | One time or a repeat: daily, weekly, monthly, or a custom interval. It saves the time zone at creation. | Starts one Unattended Run unless the Firing is skipped. |
| Watcher | One command and an interval. | Runs the command on the Bot's Computer and compares its standard output and exit code with the Watcher fingerprint. |

A Watcher fingerprint is the standard output and exit code of a Watcher's command at one check, compared with the previous check.

A Watcher check on an SSH Computer MUST have an Allow rule for its command bound to that `(Bot, Acting User, Computer)`, because nobody answers an Unattended Run's `ssh_action` card; a read-only SSH Computer runs no check.

Every repeating interval, including a Schedule's custom interval and a Watcher's interval, is at least 5 minutes. The default Watcher interval is 15 minutes. A shorter interval is refused with the minimum in the reason.

The first executed Watcher check establishes the baseline and is `checked`. A later check with the same fingerprint is also `checked`: it starts no Bot work, writes no Message, changes no Working or unread state, sends no Notification, uses no Model, and counts as no failure.

When the fingerprint changes, the Firing starts one normal Unattended Run unless it is skipped. The Run receives the command output and exit code from before and after the change.

### Creation and management

A User MAY create an Automation for a Bot they can use. In a Group, the User MUST be able to address that Bot.

A Bot that creates a Watcher on a worker-backed Hosted Computer states that each check runs on that Computer and is metered as Hosted Compute.

The Automations tab in the Bot's details panel lists each Automation the reader can read. Each row shows its name, `When to run`, next run time, state, and recent 20 Firings.

Only the creator and the Bot's owner MAY change, pause, resume, run, or delete an Automation.

A User who can read the source Chat or Group reads the list, each name, `When to run`, next run time, state, and each Firing's time and outcome. A Firing's Run status, its error, and its output reach only the creator and the Bot's owner.

For those Users, the panel directly offers Pause or Resume, Run now, and Delete. Edit opens the User's Chat with that Bot, where the User asks the Bot to make the change; no interface provides a manual create or edit form.

### Firings

A Firing is one due occurrence of an Automation, identified by `(Automation, original due time)`.

`Run now` records a Firing with the request time as its original due time. The same no-overlap, concurrency, and hourly limits apply.

For a Watcher, `Run now` performs one check. No change records `checked`; a change records `started` and begins the Bot's work.

| Outcome | What the Record holds |
| --- | --- |
| `started` | One Unattended Run and its Run id; a Watcher change says that the check found the change |
| `skipped` | No Run, and one reason: the previous Run is active, the Automation is paused, the miss exceeds 24 hours, the creator's Account is disabled, the creator can no longer use the Bot, the Space concurrency or hourly Firing limit is reached, or the creator or Space exceeded its Model quota |
| `checked` | A Watcher baseline or matching fingerprint, with no Bot work, Message, Working or unread state, Notification, Model use, or failure |

A `started` Firing keeps its Run's later result, including `failed`, in the history.

Every started Firing runs as the creator in the source Chat or Group. The result returns to that Chat or Group, and [Notification](../messaging/notification/product.md#what-starts-a-notification) sends it to the creator.

### Protection

Numeric limits use the defaults below unless the Space's configuration changes them.

An active Automation is neither `done` nor deleted.

| Protection | Default | Behavior |
| --- | --- | --- |
| No overlap | Always | A later Firing is `skipped` while the Automation's earlier Run is active, and the skip stays in history |
| Failure pause | 5 consecutive failed Runs | The Automation pauses, and the source Chat or Group states why |
| Active Automations per Bot | 50 | A create that would exceed the limit changes nothing |

An Automation Run uses the same wall-clock and Action limits as every other Run. Its defaults are tighter: 1 hour and 200 Actions, and the Space's `[limits]` configuration can change them.

The Space-wide concurrency, frequency, per-Run bounds, and Admin-wide pause in [Runaway controls](../space/product.md#runaway-controls) also apply.

### Missed and one-time Automations

When the Space was off, or a Local Computer was offline, each Automation runs only its latest missed Firing. The Bot receives both the original due time and the current time.

The default catch-up window is 24 hours. An older miss is `skipped`, counts as no failure, and stays in history.

A one-time Automation becomes `done` after its Run ends and stays until deletion.

An Automation Run is an [Unattended Run](../../CONTEXT.md). Its [Approval](#asking-before-an-action), [Question](#questions), and [Credential request](#credentials) follow the [unattended request expiry](#asking-before-an-action), which defaults to 30 minutes.

## Templates

The owner shares a Bot as a template: a link that admits any User of the Space to add a copy of the Bot.

| A copy carries | A copy leaves behind |
| --- | --- |
| Name and picture | Its `note`, `user`, `group`, and `board` entries |
| The Bot's instructions and `owner` Guidelines that still apply | Its Chats |
| The skills the Bot itself wrote | Its Computer and credentials |
| | Its Automations |

## Gaps

- Cancelling an approval is not yet available.
- A management tool does not yet manage or route to Boards (`space_list_boards`, `space_read_board`, `space_create_board`, `space_update_board`, `space_delete_board`, `space_route_to_board`), attach Skills, or attach MCP servers.
- Board-scoped Memory (`board`) is not yet implemented; only `owner`, `user`, and `group` scopes exist today.
- Board Task Runs do not yet allow spawning Subagents; Task settlement currently requires no active child lane.
- The Bot's details panel does not show approvals yet.
- An independent reviewer of approvals is not yet specified.
- A template shared across Spaces is not yet specified.
- Vault entries of kinds other than `secret`, and the browser fill or HTTP injection they enable, are not available.
- A saved entry is used without asking each time; an entry that asks before each use is not available.
- A Bot cannot generate a password or import one from a password manager.
- A Watcher that asks the Bot's Model to judge command output is not available.
- Automations have no event triggers from webhooks, email, or Slack.
- Automations accept no cron or RRULE expression.
- Automations have no visual workflow editor.
- A Bot's picture cannot be an uploaded or a generated image.
