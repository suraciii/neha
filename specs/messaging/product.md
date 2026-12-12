# Messaging

Messaging owns Chats, Messages, Files, Cards, Threads, Search, and shared Conversation state. [Group](group/product.md) owns Groups and [Notification](notification/product.md) owns notices.

## Authority

Owned by messaging. Depends on [Space](../space/product.md) for Record and Files, [Bot](../bot/product.md) for Runs, [Computer](../computer/product.md) for Workspace transfers, and [Group](group/product.md) and [Board](../board/product.md) for shared Conversations.

## Laws

1. Every Message has an author set from verified identity, belongs to one Chat, Group, or Board Thread, and keeps its stream order while the Record exists.
2. A User has at most one Chat with a Bot, and the owner's Chat exists for as long as the Bot does.
3. A Chat, Group, and Board show at most one roster state at a time, with Waiting over Working over Unread.
4. A Card's data MUST match its schema when written, and a Question or Approval Card is answered where it landed.
5. A Message's route is fixed when recorded; edits and deletions never re-route a Message or stop a Run.
6. Search covers only what the User MAY read, and every result opens at its place in the Record.

## State

[Space](../space/design.md#chat-state) projects per-Conversation state (`working`, `waiting`, `failed`, or `idle`) from Run and Approval Events. Roster rows rank Waiting > Working > Unread > idle (Unread is client-local).

## Waiting

Runs wait on Questions ([Bot](../bot/product.md#questions)), Approvals ([Approvals](../bot/approvals/product.md)), Credential requests ([Bot](../bot/product.md#credentials)), Control requests, or Screen control.

- **Resuming and expiry**: Answers, Denies (rejecting one Action), declines, or expiry resume the Run; expired waits take no answer. Screen control resumes when returned, declined, or abandoned.
- **Queueing and end**: New Messages queue behind active Runs unless answering a Question. Waits end on leave, Computer revocation, or stop/cancel; clients show only readable waits.

## Chat

A Chat holds one User's oldest-first stream with one Bot—no Threads, Tasks, or Boards; Group membership never widens readers.

- **Access**: The owner's Chat creates with the Bot; allowed Users get one Chat, disallowed Users get none. Revoked access keeps it readable (`No longer available`) and blocks sends; restored access reuses it.
- **Sending, stopping, and audience**: Sending while active steers in Steer mode or queues without stopping Runs; Question answers settle the active Run. Only the Acting User answers Chat Questions or Approvals; stopping ends active Runs and waits without reply, and deleting a Bot deletes its Chats, Messages, and Files.

## Messages

Messages carry verbatim text plus optionally one File or Card; clients MAY render Bot Markdown while the Record stores no HTML.

- **Authorship and routing**: Verified identity sets author and Acting User, never writer claims. Unpermitted working directories refuse unqueued; recipients resolve at send time (unaddressed Replies to Bots address that Bot).
- **Automation and mutations**: Automation Messages store an immutable write-time id and name under a schema-versioned field rejected by older readers (omitted otherwise). Authors edit or delete own Messages (Bot owners delete Bot Messages) without re-routing or canceling Runs; deletions hide content while keeping order and Threads.

## Files

Files live in the Space, belong to their Conversation, and MUST NOT exceed 32 MiB (larger files refuse unrecorded). Each Message carries at most one File by id, and unattached Files stay in record-order listings. Users send Files, Bots deliver Workspace files, and Bots copy only same-Conversation Files into their Workspace.

## Cards

| Kind | Holds | Actions | Owner |
| --- | --- | --- | --- |
| Approval | Action, summary, dir, reason, cautions | Allow once, Always allow (Chat), Deny | [Approvals](../bot/approvals/product.md) |
| `question` | Question, choices, supporting text | Answer or skip | [Bot](../bot/product.md#questions) |
| Control / Credential | Screen control or Vault entry ask | Accept/save/grant or decline | [Computer](../computer/product.md), [Bot](../bot/product.md#credentials) |
| `task` | State, owner, assignee, tags, needs | Create, assign, cancel, reopen | [Board](../board/product.md) |
| Page / App | Page id + version, or MCP surface | Open current version / interact | [Library](../library/product.md#page-card), [Plugin](../plugin/product.md) |

- **Approval Cards**: Carry a bounded summary (controls escaped, truncating past 4096 bytes), directory, reason, and cautions (`not_undoable` for built-in `shell`/`process_start`/`write_file`/`run_skill_script`, `changes_security`, `shares_data`). MCP Actions name the server and never alias built-in tools; Always allow keeps recorded scope verbatim ([Approvals](../bot/approvals/product.md)).
- **States and batching**: Expired or canceled Question and Approval Cards take no answer; Groups and Boards allow `Post`/`Manage` answers (Allow once / Deny). Multiple waiting Chat Approvals offer `Allow all` (Allow once each).
- **Page Cards**: Carry no title or HTML; non-readers see a generic **Private page** Card with no leak ([Library](../library/product.md#reading-and-sharing)).

## Threads

A Group or Board top-level Message is a Thread Root naming a single-level Thread. Threads isolate context, concurrency, and Task work logs; Chats have no Threads.

## Search

Users search own Chats and readable Groups and Boards (including archived Boards), never other Users' Chats, deleted content, Vault, or Bot memory. Search matches Message text, File names, usable Bots, Groups, Boards, and readable Canvases newest-first with ≤ 160-character snippets and Conversation, Bot, File, or time filters.

## Gaps

- Search returns one bounded page (newest 20 matches per kind, up to 100 after widening) with no cursor for older matches.
- Searching standalone Boards, Board Canvases, and archived Boards is not yet implemented.
