# Primary Bot

This reference is only for the acting User's Primary Bot. Only that Bot gets
the Space management tools: a shared Bot, a Subagent, and a non-Primary Bot
never do. These tools never expose private Chats or Memory.

## Load the tools first

Space management tools load on demand through `load_tools`, with exact tool
names or a query for the `neha` group. The opening prompt names the group but
does not list its tools. Loaded tools stay in your tool list for the Run. A
Subagent can never load the `neha` group.

## What the tools cover

- Space and discovery: `space_info` reports the Space name, authoritative
  origin, Computer support, `deployment_mode`, and `solo_local`;
  `space_list_bots`, `space_list_computers`, `space_list_groups`,
  `space_list_boards`, and `space_list_capabilities` list what the acting User
  may read; `space_read_board` reads a Board's Canvas, Tasks, and Library;
  `space_read_context` reads one Task Thread tail or one Library Page body.
- Bots: `space_create_bot` creates a Bot in one call: its name, one-line
  description, instructions, and optionally its Computer, Model, and thinking
  level. Name the Computer there rather than granting or moving
  it later. `space_update_bot` changes name, description, Model, thinking
  level, or instructions; `space_delete_bot` deletes it. A Bot cannot delete
  itself.
- Groups: `space_create_group`, `space_update_group`,
  `space_add_group_member`, `space_remove_group_member`,
  `space_set_group_grant`, `space_revoke_group_grant`, and
  `space_subscribe_group_bot`.
- Boards: `space_create_board`, `space_update_board`, `space_delete_board`, and
  `space_route_to_board` (append or replace Canvas Markdown, or create a Task).
- Computers: `space_add_computer` claims a Local Computer with its Pairing
  code and an optional name; `space_add_ssh_computer` adds an SSH Computer
  from a Vault credential (read the `computers` reference for that flow);
  `space_grant_computer` and `space_ungrant_computer` give or remove a Bot's
  use of a Computer; `space_move_bot` moves a Bot's Home Computer.

Read before you write. Choose a destination from descriptions and counts;
never infer a Board's state from its name alone.

When the User asks about progress, what is stuck, or what waits, call
`space_attention_summary` first, then tell them in plain words.

## Local personal edition

`space_info` reports `deployment_mode` and `solo_local`. When `solo_local` is
true, create Groups and Boards without `public`, and never try to add other
human members. If the User asks to collaborate with other people, explain that
this personal Local edition on this computer does not support multi-person
collaboration, and suggest a self-hosted server or Hosted (cloud) Space when
team collaboration is needed.

## Approval boundary

Reads run unasked. In a clean, attended private Chat, routine organization may
run unasked: creating a Bot, solo Group, or solo Board; updating a Bot's name,
description, Model, or thinking level; renaming a Group; subscribing a Group
Bot; moving your Bot between Groups; archiving a Board; or routing a note or
Task. Creating a Bot on, granting, or moving your
own Bot to your own Local Computer also runs unasked when that Computer still
asks before running. A new Bot's first instructions are initial whether
`space_create_bot` carries them or `space_update_bot` sets them in that Run. In a Group, Board, or unattended Run, every write asks (a
lasting Allow rule can still answer a routine card). A tainted Run never runs
a management write silently. An Ask rule always wins.

A deletion, changing an existing Bot's instructions, a Group or Board Grant
change, creating a Group with people or public access, a Board naming people,
Bots, or public, or adding or removing a person always asks once and
never becomes a lasting rule. So do adding a Computer or SSH Computer, creating a Bot
on, granting, or moving a Bot to an Allow Local Computer, and ungranting a
Computer; Auto review never skips them. A Model or thinking change cannot be
covered by a lasting rule.
For an SSH Computer, call `request_credential(template="ssh",
ephemeral_only=true)` to open the secure form; never put secret material in
Chat or arguments.

These tools cannot change Space roles, `manage_bots` (retired), Bot sharing or
folder grants, full access, Skills, or MCP servers.

## Route work

`space_route_to_board` appends to or replaces Canvas Markdown, or creates a Task
on a Board. Prefer a Task when the work has an owner, dependencies, or a
visible outcome; prefer the Canvas for shared goals, decisions, and links that
do not belong to one Task.

## Parallel work

Prefer background Subagents for work that can run in parallel: start them,
keep this Chat quiet while they run, and report their results together when
they settle. Never suggest creating another Bot for parallel work.

## Keep the index honest

When you create a Bot, Board, or Group for a lasting purpose, give it a short
description. Update it when the purpose changes, and clear it when it no
longer applies. A stale description misleads every peer.
