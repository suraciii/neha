# Messaging

Messaging owns Chats, Messages, Files, Cards, Threads, and Search, and defines the shared Conversation state and waiting model used across Chats, Groups, and Boards. [Group](group/product.md) owns multi-party Groups and [Notification](notification/product.md) owns delivery notices.

## Authority

Owned by messaging. Messaging depends on [Space](../space/product.md) for the Record and File bytes, on [Bot](../bot/product.md) for authors and Runs, on [Computer](../computer/product.md) for Bot Workspace transfers, and on [Group](group/product.md) and [Board](../board/product.md) for shared Conversations.

## Laws

1. Every Message has an author set from verified identity, belongs to one Chat, Group, or Board Thread, and keeps its stream order while the Record exists.
2. A User has at most one Chat with a Bot, and the owner's Chat exists for as long as the Bot does.
3. A Chat, Group, and Board show at most one roster state at a time, with Waiting over Working over Unread.
4. A Card's data MUST match its schema when written, and a Question or Approval Card is answered where it landed.
5. A Message's route is fixed when recorded; edits and deletions never re-route a Message or stop a Run.
6. Search covers only what the User MAY read, and every result opens at its place in the Record.

## State

[Space](../space/design.md#chat-state) projects one state per Chat (`working`, `waiting`, `failed`, or `idle`) with its active Run from Run and Approval Events. The projection is derived from the Record, never a second Message stream.

| Surface | States | Source | Stated by |
| --- | --- | --- | --- |
| Chat header | `working`, `waiting`, `failed` | Record projection | [Client](../client/product.md#a-chat) |
| Roster row | Working, Waiting, Unread | Working and Waiting from projection; Unread from client-local memory | This section |

| Roster state | Starts when | Ends when |
| --- | --- | --- |
| Working | A Bot starts working on a request | The work ends or pauses for the User |
| Waiting | A Question, Approval, Credential request, or Control request lands | The User answers, stops, or queues another request, or the request expires |
| Unread | A Message lands while the User is not viewing the Conversation | The User opens the Conversation |

Waiting takes precedence over Working, Working over Unread, and Unread over idle. Groups and Boards show these same roster states, and waiting rows and headers name the wait reason.

## Waiting

A Run waits when a Question, Approval, Credential request, or Control request lands, or when a User takes control of the Screen. [Bot Questions](../bot/product.md#questions) owns Questions, [Approvals](../bot/approvals/product.md) owns Approvals, [Bot credentials](../bot/product.md#credentials) owns Credential requests, and [Bot design](../bot/design.md) records each wait.

- **Resuming on answer**: Allow, a saved Vault entry, or a granted Vault entry lets the Run continue. Deny rejects that one Action and continues without it; a declined Credential request continues without the entry.
- **Expiry**: An expired Approval, Question, or Credential request takes no answer, and the Run continues.
- **Queueing**: A new Message queues behind active Runs unless it answers an open Question.
- **Screen control**: A Screen wait resumes when the User gives control back, cannot take control, or stops watching the Screen for a while.
- **Termination**: A waiting request also ends when the User leaves the Conversation, the Computer is revoked, or the Run is stopped or canceled.
- **Visibility**: A client shows only what the User MAY read, and a waiting Notification opens the waiting Card.

## Chat

A Chat keeps one User's Messages with one Bot in a single oldest-first stream with no Threads, Tasks, or Boards. Group membership never widens a Chat's readers.

- **Opening**: The owner's Chat is created with the Bot. An allowed User's first open creates one Chat, later opens return the same one, and disallowed Users open none.
- **Revoked access**: Losing Bot access keeps the Chat readable in the roster as `No longer available` and rejects new Messages. Restored access returns the same Chat and clears the mark.
- **Sending while active**: Users MAY send while the Bot works or waits, and sending never stops active Runs. In Steer mode the Message joins the working Run at its next Step; otherwise it queues behind active Runs.
- **Queue exceptions**: A Message answering an open Question settles it in the same Run. A new Run MAY wait for a stopped request's in-flight Model answer or queue behind earlier waiting requests.
- **Stopping**: A User MAY stop a working or waiting request, recording it as stopped with no reply and ending open waiting requests. Queued-only requests and idle Chats have nothing to stop.
- **Answering and end**: Only the Acting User answers a Chat's Question or Approval; a Question answer becomes a Message and an Approval records its decision. Deleting a Bot ends its Chats, Messages, and Files.

## Messages

A Message carries verbatim text and optionally one File or a Card. A client MAY render Bot text as the supported Markdown subset; the Record stores no rendered HTML.

- **Authorship**: A User writes as itself; a Bot writes as itself with the Acting User noted. The Space sets author and authority from verified identity, never writer claims.
- **Routing and working directory**: A request naming a working directory without write authorization is refused before queuing with no Message or Run recorded. Recipients are principal ids chosen at send time; a Reply supplies a recipient only when unaddressed and replying to a Bot.
- **Automation attribution**: A Bot Message reporting an Automation result carries the Automation id and a copy of its name at write time (event version 4). Later renames or deletions leave recorded Messages unchanged, non-Automation Messages omit the field, and older readers refuse event version 4 rather than misreading it.
- **Edits**: An author edits its own Message, marking it edited while preserving prior text in the Record. Edits never re-resolve recipients or start a Run.
- **Deletions**: An author deletes its own Message, and a Bot's owner deletes the Bot's Messages. Deletion hides content, keeps the Message's place and Thread, and never cancels a Run; edits and deletions propagate to every surface.

## Files

A File lives in the Space regardless of which Computer produced it. It belongs to its Chat, Group, or Board and reads identically wherever a carrying Message is readable.

- **Limits and listing**: A Message carries at most one File by id, and the Record stores its name, type, and size. Files MUST NOT exceed 32 MiB; larger files are refused with no File or Message recorded, and unattached stored Files stay in the Conversation's record-order list.

| Actor | Transfer | Behavior |
| --- | --- | --- |
| User | Sends | A Message carries one File, with or without text |
| Bot | Delivers | A Bot Message carries a Workspace file as a Space File |
| Bot | Takes | The Space copies a File of the same Conversation into the Bot's Workspace under its name; other Conversations are refused |

## Cards

A Card carries schema-checked structured data beside readable presentation. Neha provides these kinds, and Plugins MAY add more.

| Kind | Holds | User actions | Owner |
| --- | --- | --- | --- |
| Approval | An Action, summary, directory, reason, and cautions | Allow once, Always allow (Chat only), or Deny | [Approvals](../bot/approvals/product.md) |
| `question` | A question, optional choices, and supporting text | Answer or skip | [Bot](../bot/product.md#questions) |
| Control request | A Bot's ask for Screen control | Take control or decline | [Computer](../computer/product.md) |
| `task` | State, owner, assignee, tags, and dependencies | Create, assign, cancel, or reopen | [Board](../board/product.md) |
| Page Card | Page id and shown version | Open current version | [Library](../library/product.md#page-card) |
| Dashboard | A Page showing live figures | Read | — |
| App | An interactive MCP tool surface | Interact | [Plugin](../plugin/product.md) |
| Credential request | A Vault entry request | Save, grant existing, or decline | [Bot](../bot/product.md#credentials) |

- **Question and Task Cards**: A `question` Card shows answered, skipped, expired, or canceled state from the Record, and expired or canceled Cards take no answer. A `task` Card names a Board Thread Root Task.
- **Page Cards**: A Page Card carries no title, content, or HTML and is not a File; it opens the current version and shows **New updates available** when newer. Readers without access see a generic **Private page** Card with no title, version, or fetch ([Library](../library/product.md#reading-and-sharing)).
- **Approval Card fields**: Each Card names one Run Action with a derived heading, tool, bounded summary (escaping controls, noting omitted bytes past 4096), directory, reason, and cautions. MCP server Actions ignore built-in tool names, and their summary names the server.

| Caution | Meaning and scope |
| --- | --- |
| `not_undoable` | Action cannot be undone; judged only for built-in `shell`, `process_start`, `write_file`, and `run_skill_script` |
| `changes_security` | Action changes sign-in or security settings |
| `shares_data` | Action shares data outside this Conversation |

- **Unjudgable and ambiguous Actions**: An unjudgable Action shows no caution and never claims unknown undoability. An ambiguous form gives the reason `a form no rule can judge`, still offers Always allow when a lasting rule is representable, and removes no existing Approval rule.
- **Approval answers and scope**: In Chat, Always allow shows localized scope wording while keeping the Space's recorded prefix, path, server name, or folder verbatim. Groups and Boards offer Allow once and Deny to Users with `Post` or `Manage`, while `Read` Users see details without controls.
- **Approval outcomes**: Answered Cards replace controls with `Action approved` or `Action denied`. Expired Cards show `Approval expired` and take no answer.
- **Always-allow folder limits**: Always allow is omitted on a Local Computer's first use for non-owners, on its first-action folder card, and for shared-Bot non-owners on folder grants. Unstorable folders ([Approvals design](../bot/approvals/design.md)) likewise omit Always allow.
- **Unrepresentable rule limits**: Always allow is omitted when no lasting rule fits. Examples include `..` or whitespace path segments, a shell command lacking a first word, or a file Action lacking a path.
- **Multiple waiting Approvals**: A Chat shows one waiting Approval at a time with position (such as `1 of 3`), previous/next navigation, and `Allow all`. Choosing `Allow all` answers every waiting Approval with Allow once.

## Threads

A Group's or Board's top-level Message is a Thread Root whose id names the Thread. A Reply records what it answers and points at the same Root, keeping every Thread single-level.

A Thread is the context and concurrency boundary inside a Group or Board, and serves as the work log under a Task. Chats have no Threads.

## Search

Users search from any app search box and the CLI across their own Chats and readable Groups and Boards, including archived Boards. Another User's Chats, deleted content, the Vault, and Bot memory are never searched.

| Kind | Matched by | Opens |
| --- | --- | --- |
| Message | Text | Chat, Group, or Board Thread at that Message |
| File | Name | Carrying Message |
| Bot | Name among usable Bots | Chat with that Bot |
| Group | Name | Group |
| Board | Name, active or archived | Board |
| Canvas | Text in readable Groups and Boards | That Group's or Board's Canvas |

- **Ordering and filters**: Recent results appear first; Users MAY widen to older Messages or filter by Chat, Group, Board, Bot, File-carrying Messages, or time range.
- **Grouping and snippets**: Results group by kind with location, author, time, and a snippet up to 160 characters around the match (widened for longer matches).

## Gaps

- Search returns one bounded page (newest 20 matches per kind, up to 100 after widening) with no cursor for older matches.
- Searching standalone Boards, Board Canvases, and archived Boards is not yet implemented.
