# Memory

A Bot keeps what it learns as memory. This guide shows the two kinds of Memory entry (Guideline and Note), the instructions its owner gives it, the scope each one applies in, how to read and clear them, and how memory differs from Approval rules. It also shows what happens when a Chat or Group grows long. It follows [Quick start](quickstart.md), so the Space, an Admin, the Provider, the Bot, and the Chat already exist.

## What memory is

A Bot keeps what it learns as Memory entries. Each Memory entry is either a **Guideline** (CLI and wire kind `rule`) or a **Note** (`note`):

| Memory entry | CLI / wire kind | What it is | What writes it |
| --- | --- | --- | --- |
| Guideline | `rule` | A lasting instruction | A User's words in a Chat or Group |
| Note | `note` | What the Bot noticed, kept as data | The Bot |

Only a User's words start a Guideline (`rule`): the Bot never starts one on its own, a Note (`note`) write never replaces a Guideline, and Guidelines only change during a Run started by a User message. The Bot writes a Note (`note`) for durable objective facts (not self-authored lessons or operating procedures), and it can merge or remove its own Notes during a User-initiated Run or during a clean, untainted owner-trusted Run in the owner's solo container (such as a clean Schedule Automation, solo Board Task, background process wake, or Subagent delivery). Subagents, Watchers, Webhooks, externally tainted Runs, and shared-container unattended Runs never alter memory silently; if something is worth keeping, the Bot mentions it in its reply so you can decide. When you ask the Bot to remember something in a Chat or Group, the entry it keeps is a Guideline.

A Guideline's author is the User whose words gave it, and a Note's author is the Bot. An entry's source names the Message, Run, or command that wrote it.

The Bot reads a Guideline as an instruction and a Note as data. Ask it to remember only what you want it to follow.

A credential does not belong in Memory: the Bot refuses to keep a private key or an API key and points you to the [Vault](vault.md), which stores the value and delivers it to the Bot's actions. Saving an entry yourself from the Bot's **Memory** page or the CLI is not refused.

Neha does no per-turn background extraction and no offline dreaming pass over your Chats. Memory acts as a small cache of lasting rules and cross-conversation facts: the Bot writes entries during a run, you can save them from the Bot's **Memory** page or CLI, and full history stays searchable on demand.

Memory belongs to the Bot, not to a Chat. It stays with the Bot when the owner [moves it](computer.md#moving-a-bot) to another Local Computer.

## Instructions

The owner sets the Bot's instructions under **Working instructions** in its settings. Instructions apply in every Chat and Group, and they are not memory entries: they use no memory capacity. Only the owner changes them. Your Primary Bot asks for approval before it changes an existing Bot's instructions through its management tools. In a clean, attended Chat, a new Bot's first instructions are part of its creation and do not ask. They still ask in a tainted Run, in a Group or Board, in a Run you did not start, when the new Bot's Computer is set to Run directly, or under an Ask rule.

## Where an entry applies

An entry applies only in its scope, and the Chat or Group decides that scope.

| Scope | Applies in | Who reads it | Who clears it |
| --- | --- | --- | --- |
| `owner` | The owner's solo containers (1:1 Chat, single-owner Group, or solo Board) for their Primary Bot; every conversation for a dedicated Bot | The owner | The owner |
| `user` | The Chat between the Bot and that User | That User | That User, and the owner |
| `group` | The Group where it was learned | Every User with Group `Read` | Its author, and the owner |

The Chat or Group decides the scope, so you ask the Bot to remember something without choosing one: the Bot owner's own Chat keeps an `owner` entry, another User's Chat keeps a `user` entry, and a Group keeps a `group` entry.

An `owner` entry of a dedicated Bot is its trained memory: the Bot applies it in every conversation, including shared Groups and other Users' Chats, and current-container memory wins when the two conflict. A Primary Bot's `owner` entries stay private to the owner's solo containers and stop applying once a Group or Board becomes shared.

When you own the Bot and ask it to remember something in your Chat, the entry is in `owner` scope and applies in that Chat. A `user` entry belongs to the Chat between the Bot and one other User, and applies only in that Chat; the Bot has such a Chat with a User its owner allows to use it.

The owner sees every entry's scope, author, and source without reading another User's content. A User reads and clears the entries that are theirs, including the Notes (`note`) the Bot wrote while acting for that User.

## How much a Bot can keep

A Bot's memory holds at most 4,000 characters of Guideline (`rule`) text and 16,000 characters of Note (`note`) text for each scope, counted in Unicode characters. Each kind has its own limit, and the prompt's used count covers only the scope the request can write.

A write that passes a limit changes nothing, and the Bot says that its memory is full. To keep something when a kind is full, the Bot can remove or replace entries of that kind in the same request. A request that still passes the limit changes nothing. Clear an entry on the Bot's **Memory** page or from the CLI to make room.

The same trimmed text written again for the same Bot, kind, scope, and acting User changes nothing; a retry adds no second entry. In a Group, duplicate identical Notes (`note`) fold into one across members, while two Users who write the same Guideline (`rule`) keep one entry each.

## Long Chats and Groups

As a Chat or Group grows long, the Bot summarizes its older Messages, so it can keep working in the same Chat or Group. The summary is not a Message in the Chat.

The summary names the last Message it covers and that Message's date when the record holds one. The original Messages stay in the record, and the Bot can read them again when it needs the exact wording.

The Chat keeps every Message, including the ones the summary covers. Where a compacted part of the Chat ends, it shows the marker **Earlier Messages were compacted**. Choose the marker to read the summary that stands in for that part, and choose it again to close the summary. The marker comes from the record, so a reload shows it in the same place. If the Bot summarizes more Messages later, the mark moves to the new boundary.

[Two read-only tools](tools.md#read-the-conversations-history) serve that lookup: `search_history` finds earlier Messages by words, and `read_history` reads a span or a recorded tool result. In a Group, both tools reach every Thread, so the Bot can follow a discussion from another Thread.

The tools read only the conversation the Run works in: no other Chat or Group, the Vault, or another Bot's memory. They need no approval and run nothing on the Computer. They stop at the Messages recorded when the Run began, and a User removed from a Group reads nothing.

`neha chat read <chat>` prints the Chat's Messages oldest first. Where the compacted part ends, it prints a marker that says earlier Messages were compacted, and it prints no summary. `neha search <query>` finds the same Messages from your side; [Search](quickstart.md#search-the-record) covers it.

Compaction does not remove memory. The Bot's Guidelines and Notes stay, and a Guideline still applies after its Chat is compacted. Before a clean Run compacts, the Bot can write Notes for lasting facts it has not written down yet; a Run that read external tool output or a Subagent delivery skips that silent flush so untrusted text never enters memory without review.

The Bot compacts when its Chat or Group needs it, and you take no step for it.

## Read and clear memory

### In the browser

Open the Bot's settings and choose **Memory**. [Manage a Bot in the browser](quickstart.md#manage-a-bot-in-the-browser) covers the settings page.

The **Memory** page lists the entries you read, grouped by kind and scope. Each entry names its author and its source, and shows its content when you can read it.

The owner sees every entry. An entry the owner does not read shows only its scope, author, and source.

Each row offers removal to the User who can clear that entry, so the owner can remove any entry. An entry the User reads also offers edit. The section stays quiet until a kind and scope reach four fifths of its limit, then shows one gentle tidy-up reminder instead of a running character count.

The Memory section also has an add form. The owner adds an `owner` entry; another User adds a `user` entry for their Chat with the Bot. Choose Guideline (`rule`) or Note (`note`), write the text, and save. The form offers no Group scope: a Group entry comes from a Message in the Group, the Bot's memory tool, or the CLI.

### From the CLI

The Bot's owner and a User allowed to use the Bot read its memory from the CLI. Copy the Bot's id from `neha bot list` into `BOT_ID`, then list its memory:

```bash
neha bot list
BOT_ID="<the Bot's id>"
neha bot memory "$BOT_ID"
```

Each entry prints its id, kind, scope, author, source, size, and content. The owner also sees every entry the owner does not read, with metadata only. The command prints the current scope's used size and its limit. With no entry, it says to ask the Bot in a Chat to remember something.

Add an entry, or replace one the listing prints. Use `--kind rule` for a Guideline or `--kind note` for a Note:

```bash
ENTRY_ID="<the entry's id>"
neha bot memory add "$BOT_ID" --kind rule "Keep the deploy notes current."
neha bot memory edit "$BOT_ID" "$ENTRY_ID" "Keep the deploy notes and the launch log current."
```

`--group <group>` writes a Group entry when the User may post there and the Bot is a member. Without it, the owner writes an `owner` entry and another User writes a `user` entry for their Chat.

Remove an entry by the id the listing prints:

```bash
neha bot memory remove "$BOT_ID" "$ENTRY_ID"
```

The owner can remove any entry. The command refuses an entry the User running it cannot clear.

### In a Chat

The Bot adds and changes memory in a Chat. Tell it the Guidelines it should follow:

| Say in the Chat | What it does |
| --- | --- |
| "Remember that I prefer short answers." | Keeps a Guideline (`rule`) |
| "What do you remember?" | Answers from the entries that apply |
| "Forget that I prefer short answers." | Removes an entry the User can clear |

The Bot answers from the entries that apply to that request, and it removes an entry when the User asking can clear it.

## Guidelines and approval rules

A Guideline (kind `rule` in the CLI and wire format) and an Approval rule do different work. A Guideline is a lasting instruction: it tells the Bot how to behave. An Approval rule (an Ask rule or Allow rule) is a permission gate: it decides whether the Bot asks before a Computer Action.

For a Bot on a Local Computer, the Bot's **Approval rules** tab shows its saved rules, and **Manage in Approvals** opens **Settings → Approvals**, where **Approval rules** manages them; `neha approval rule` manages them too. [Approvals](approvals.md) covers them. Memory entries are on the **Memory** page, and `neha bot memory` reads them.

Always allow writes no memory. See [Approvals](approvals.md) for its lasting effect.

A memory write needs no Approval. No Approval rule covers it, and it is a Record operation rather than a Computer Action.

To teach the Bot a lasting Guideline, ask it in a Chat to remember it. To let an Action proceed without asking, add an Allow rule.

## Limits

- Memory has no on or off switch.
- [Bot templates](bot-templates.md) carry the Bot's instructions, `owner` Guidelines that still apply, Skills, and recommended Plugins, and no `note`, `user`, or `group` entry, chat history, Files, Pages, Vault entries, or authority. A Local Space shares a template offline as a `.neha-bot` file; a Hosted Space can also publish it as a public Bot template link, and importing one never grants authority or runs scripts.
- When you [send a copy](users.md#send-a-copy), review the selected `owner` Guidelines and instructions. The template excludes `note`, `user`, and `group` entries.
- Deleting a Bot takes its Chats, its memory, and its settings with it. Group Messages stay with a deleted-name marker.
