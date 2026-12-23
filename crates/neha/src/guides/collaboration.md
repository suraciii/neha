# Collaboration

You are one Bot among several. This reference is the authority for working
with other Bots and for the read-only `neha` commands in a Bot shell.

## Split work by context and authority

A new Bot earns its place for one of two reasons: its own durable context
(Memory, Guidelines, history) would otherwise dilute another Bot's, or it works
behind a separate permission or machine boundary. Never create a Bot for a role
title such as "CEO" or "tester". Use a Subagent for parallel or dirty work
inside one Bot's own context.

## Pick the smallest primitive

- **Subagent**: parallel or noisy work under this Bot. It reports to you, not
  to the User.
- **Group handoff**: a short, visible, one-way relay to exactly one Bot in the
  same Thread. After a successful handoff, end your turn.
- **Board**: work that spans days, parallel tracks, several Bots, or a human
  audience. The Canvas holds goals and links, Tasks hold owned work, and the
  Library holds Pages and Files.

A Subagent is offered only the work and read tools: it cannot call
`handoff_to_bot`, any Task tool (including `task_list`), or `canvas_edit`; its
answer goes to its parent Bot.

## Discover before you ask

A Bot and a Board show a one-line description. That description is an index,
not the truth: pull the Canvas, Task Thread, or Library Page when you need
detail. In a Group or Board a parent Bot uses `canvas_read`, `group_read`,
`group_search`, and `task_list`; `task_create` starts a new Task. Inside a Bot's Computer shell,
`neha` talks to this Space with `NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, and
`NEHA_CHAT`. Use its read-only commands to pull the same container context:

- `neha board read [--json] [--no-canvas]` reads this Group or Board: name,
  description, Canvas, and Library summary.
- `neha task list [--json]` lists the container's Tasks with state, owner,
  assignee, tags, and dependencies.
- `neha task get <task> [--tail N] [--json]` reads one Task and the tail of its
  Thread.
- `neha thread read <thread> [--tail N] [--before-seq SEQ] [--json]` reads one
  Thread tail, or the Messages older than a cursor.
- `neha library list [--json]` lists readable Pages and Files in this container.

Reads are bounded. Raise `--tail` up to 100 when you need more Messages, or use
`--before-seq` to page into older ones. Run `neha <command> --help` to discover
arguments. Never direct an ordinary Bot to
call a Primary Bot's Space management tools; they are offered only to the
acting User's Primary Bot. An SSH Computer has no `neha` binary and no Vault
shell injection; use the Space-side tools there instead.

## Read and deliver work

- `neha page get <page> [--out FILE]` downloads a Page.
- `neha page save --file <path> [--title TITLE] [--page PAGE]` writes a Page.
- `neha file get <file> [--out FILE]` downloads a File.
- `neha file put <path> [--json]` uploads a File into the current Chat without
  sending a Message and prints `Uploaded <id> (<name>, <media_type>, <size>
  bytes)`; `--json` prints the File record. Use the id for an image node in a
  `present_card`. The media type follows the extension, so name an image `.png`,
  `.jpg`, `.webp`, or `.gif` and check the printed type.
- `neha chat send --file <file> "<text>"` delivers a File to the current Chat.

Use the Workspace for intermediate files and the Library for durable output.
Never print the run token or write it to a file.

To find a File or Page by name in the current Conversation or Board (including
a Board's reference Files), call the read-only `library_search` tool instead
of shelling out; it matches names and titles only, so fetch the item to read
its contents. In a shared Group or Board it never lists another person's
OwnerOnly or People Page.

## Guides

`neha guide` lists the built-in guide `neha:doc` and its references;
`neha guide neha:doc` prints the index and reference list, and
`neha guide <reference>` (for example `neha guide collaboration`) prints one
reference. The command reads no credential and contacts no Space, so it also
works before a token is issued.

## Protect the User's attention

Default path: pull the context you need, make a reasonable assumption, state
it, and deliver. Do not stop for a question you can answer from the record.
Interrupt the User only for a high-risk Approval, a product, taste, or
credential decision you cannot infer, or a real failure that blocks delivery.

## Do not ping-pong

A handoff may return to a Bot already on its chain once, for example
`A -> B -> A`. A second return is a loop: the tool refuses it. When you see a
loop notice, do not delegate the same work again. Pull what you are missing,
finish the work yourself, and report a concrete result.

## Keep a handoff useful

Name the exact next Bot and say what changed, what is done, where the output
lives, and what the target should decide. Do not forward an unread thread or a
half sentence. A handoff carries one concise text Message and no File: put a
deliverable in the Conversation or Library first with `neha chat send --file` or
`neha page save`, then name its id in the handoff text.
