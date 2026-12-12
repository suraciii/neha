# Message

## Authority

Owned by [messaging](../product.md). A Message depends on [Space](../../space/product.md) to hold its Files, and on [User](../../../CONTEXT.md) and [Bot](../../bot/product.md) as its authors. [Computer](../../computer/product.md) gives a Bot the Workspace it moves Files through.

## Laws

1. Every Message has an author, set from a verified identity.
2. A Message keeps its place in the stream for as long as the record exists.
3. A Card's data matches its schema at the moment it is written.

## Content

A Message carries text, and it can carry a File or a Card.

| Kind | A user sees | A program reads |
| --- | --- | --- |
| Text | The text | The text |
| Text with a File | The text and the file | The text and the File's id, name, type, and size |
| Card | A rendered card | The Card's data, valid against its schema |
| `question` Card | A rendered Question Card | The Bot-owned question, optional options, and optional supporting text |
| `task` Card | A Task on a Board Thread Root | The Task named by the Card |

The text is stored as the author wrote it. A client MAY render a Bot Message's text as the supported Markdown subset; the record stores no rendered HTML.

## Automation attribution

A Bot Message that reports an Automation's result carries that Automation: its identifier and a copy of its name at the moment the Message was written. The Record keeps the copy, so renaming or deleting the Automation changes no Message already recorded, and a reader still sees what produced the result.

Only a Message from an Automation carries the field; every other Message has none. The field travels as event version 4, and a reader that predates it refuses the event as a newer version rather than misreading it. Every reader of the Conversation, including a Group reader, reads the same attribution.

A Card has a kind. [Messaging](../product.md#cards) states the kinds Neha provides and who owns each, and a Plugin can add more.

The Bot owns a `question` Card's data. [Bot product](../../bot/product.md#questions) owns its behavior.

A `task` Card names a Task on a Board Thread Root. [Board](../../board/product.md) owns its state and scheduling.

A `question` Card shows its answered, skipped, expired, or cancelled state from the Record. An expired or cancelled Card takes no answer.

A Page Card names a Page and the version its Message showed. It carries no Page content, title, or HTML, and it is not a File. It opens the Page's current version, never the version it names; when the current version is newer, the Card says **New updates available**.

A reader without Page access sees a generic **Private page** Card. It shows no title or version, and requests no Page content. [Library](../../library/product.md#reading-and-sharing) owns who reads a Page, its versions, and the viewer.

An Approval card names one action of one run. Its heading is a sentence about the Bot, such as "Allow Ada to run a command on your computer?". The client derives that sentence from the action's tool and the reason the Bot asks.

The card shows the action's tool, the summary the Space bounded, the directory the action lands in when the Run named one, why the Bot asks, and the cautions the Space names about the action.

A caution is one of:

| Caution | What it says |
| --- | --- |
| `not_undoable` | The action cannot be undone. |
| `changes_security` | The action changes sign-in or security settings. |
| `shares_data` | The action shares data outside this Chat. |

The Space names a caution when it can judge the action. The built-in tools that name `not_undoable` are `shell`, `write_file`, and `run_skill_script`; an action it cannot judge names none. A card with no caution shows none, and it never says that the action's undoability is unknown.

An action of an MCP server is not judged by a built-in tool's name, whatever the server calls its tool, and the Space's summary names the server it belongs to.

An ambiguous form gives the reason `a form no rule can judge`, not an Approval rule the User set.

The summary escapes control characters and says how many bytes it leaves out when it is longer than 4096 bytes.

When an Approval rule asks and the action can make a lasting Approval rule, the card shows what Always allow covers. It names the shell prefix, the file directory, the Workspace root, the whole tool, one script, one server's tool, or the folder a Grant writes in.

The client words that range in the reader's language. The recorded prefix, path, server name, or folder keeps the spelling the Space gave it.

It offers Allow once, Always allow, and Deny. The first use of a Local Computer offers Always allow only to the machine's owner.

An Approval in a Group or Board offers Allow once and Deny to every User with `Post` or `Manage`. Every Group or Board reader sees the same action details; Read-only Users receive no answer controls.

A card that the User answered shows its outcome in place of its actions: Action approved or Action denied. A card whose offer ended without an answer shows Approval expired and takes no answer.

A Chat can hold more than one waiting approval. The client shows one waiting card at a time, names its place such as "1 of 3", and offers the next card, the previous card, and Allow all while several wait. Allow all answers every waiting card with Allow once.

After first use, an approval for a folder the owner has not granted offers Always allow, which grants that folder for later runs, only when a grant can store the folder. [Bot design](../../bot/design.md#approvals) states which folders a grant can store. That reason also names the first action of a Local Computer, whose card shows no Always allow.

A User the Bot is shared with sees no Always allow on a folder grant: only the owner makes a lasting grant, and that User allows the action once.

An Approval triggered by an Approval rule offers no Always allow when the action cannot make a lasting Approval rule. That covers a path with a `..` or all-whitespace component, a shell command with no first word, or a file action with no usable path.

An ambiguous form still offers Always allow when the action can make a lasting Approval rule, and that answer removes no Approval rule.

## Sending a Message

A request that names a working directory carries the write authorization for it. A request that names a directory without that authorization is refused before it joins a queue, and it records no Message and no run.

A Message's recipients are principal ids chosen when it is sent. A Reply supplies a recipient only when the Message has no explicit recipient and the Message it answers belongs to a Bot.

The Space fixes a Message's route when it records the Message. An edit changes its text and keeps its earlier text in the record; it does not resolve recipients again or start a Run. A deletion hides the content and does not cancel a Run.

## Files

A Message carries at most one File. A Message names the File by its id, and the record keeps the File's name, type, and size.

A File belongs to the Chat, Group, or Board it was sent in. The Files of a Chat, Group, or Board form one list, in the order the Space recorded them. [Search](../search/product.md) covers finding a File by its name.

A File enters the conversation when the Space stores its bytes. A Message can carry it, and a File that no Message carries stays in the list. [Space](../../space/product.md) covers the bytes.

A File lives in the Space. A Message with a File reads the same from every client, and any client that reads the Message downloads the same File.

A File is readable wherever a Message carrying it is readable.

A File moves in three ways:

| Who | Move | What happens |
| --- | --- | --- |
| A User | Sends | A Message carries one File, with or without text |
| A Bot | Delivers | A Message from the Bot carries a file of its Workspace as a File |
| A Bot | Takes | The Space writes a copy of a File of the conversation into the Bot's Workspace under the File's name. The File stays in the conversation, and a File of another conversation is refused. |

A File is at most 32 MiB. The Space refuses a larger file, tells the sender, and records no File and no Message.

## Threads

A Group's or Board's top-level Message is a Thread Root, and the Root's id names the Thread. A Reply keeps the Message it answers and belongs to that Root's Thread.

A Reply to a Reply points at the same Root, so a Thread has one level. A Thread is the context and concurrency boundary inside a Group or Board.

A Chat has no Threads. Under a Task, the Board Thread is the work log.

## Edits and deletion

An author edits its own Message. The edit is marked, and the record keeps the earlier text.

An author deletes its own Message, and a Bot's owner deletes the Bot's Messages. The content is hidden, the Message keeps its place, and its Thread stays.

An edit or a deletion appears on every client and every surface that carries the Message.

## Authors

A User writes as itself. A Bot writes as itself, and the record notes the User it acted under.

The Space sets the author from the verified identity; what the writer claims never sets it.
