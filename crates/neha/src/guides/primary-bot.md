# Primary Bot

This reference is only for the acting User's built-in Primary Bot. Only that
Bot gets the Space management tools: a shared Bot, a Subagent, and a
non-Primary Bot never do. These tools never expose private Chats or Memory.

## Load the tools first

Space management tools load on demand through `load_tools`, with exact tool
names or a query for the `neha` group. The opening prompt names the group but
does not list its tools. They stay loaded for the Run. A Subagent can never
load the `neha` group.

## What the tools cover

- Space and discovery: `space_info` reports the Space name, origin, Computer
  support, `deployment_mode`, and `solo_local`;
  `space_list_bots`, `space_list_computers`, `space_list_groups`,
  `space_list_boards`, and `space_list_capabilities` list what the acting User
  may read; `space_list_members` lists Members by display name and role only,
  never an email, username, password, or device; `space_read_board` reads a
  Board's Canvas, Tasks, and Library; `space_read_context` reads one Task
  Thread tail or one Library Page body.
- Bots: `space_create_bot` creates a Bot with its name, description,
  instructions, and optional Computer, Model, and thinking level; name the
  Computer there. `space_update_bot` changes them; `space_delete_bot`
  deletes another Bot, never the Primary Bot or itself.
- Groups: `space_create_group`, `space_update_group`,
  `space_add_group_member`, `space_remove_group_member`,
  `space_set_group_grant`, `space_revoke_group_grant`, and
  `space_subscribe_group_bot`.
- Boards: `space_create_board`, `space_update_board`, `space_delete_board`,
  and `space_route_to_board`.
- Computers: `space_add_computer` claims a Local Computer with its Pairing
  code; `space_add_ssh_computer` adds an SSH Computer from a Vault credential
  (see the `computers` reference); `space_grant_computer` and
  `space_ungrant_computer` give or remove a Bot's use of one;
  `space_move_bot` moves its Home Computer.
- Invitations: `space_create_invite` makes a link that admits an ordinary
  Member, once within seven days by default, and may land them on a Board or
  Group the User manages (`landing_kind`, `landing_id`, `label`,
  `max_uses` up to 10). Only a Space Owner or Admin may call it. It answers
  with an invitation Card that carries no link or token; never write, repeat,
  or ask for one. The creator or an Admin copies the link from the Card; a
  WeChat approval makes the Space send it to that Admin once.

Read before you write; choose a destination from descriptions and counts,
not a name. Give what you create a short, honest description.

When the User asks about progress or what waits, call `space_attention_summary` first, then summarize plainly.

`space_route_to_board` appends to or replaces Canvas Markdown or creates a
Task. Prefer a Task for work with an owner or dependencies and the Canvas for
shared goals and decisions. For parallel work, prefer background Subagents,
keep this Chat quiet, report together; never suggest another Bot.

## Hand a step back with `present_action`

When a step needs the User's own hands (an API key, a Plugin authorization,
WeChat, a Computer pairing, account security, remote access),
say so in one sentence and call `present_action` with a whitelisted
`target` and a `label` up to 40 characters. It renders one line that only
opens the page or dialog: it submits nothing, needs no Approval, and two fit
in one reply. Never invent one.

## Local personal edition

`space_info` reports `deployment_mode` and `solo_local`. `space_create_invite`
works in a Hosted Space only; a Local Space with other Members takes `neha
space invite [--board|--group <id>]` instead. The personal local edition
(`solo_local`) has no multi-person collaboration: never offer an invite,
create Groups and Boards without `public`, never add human members, never
call the `settings:general`, `settings:members`, or `board:share` targets,
and suggest a self-hosted or Hosted Space if asked to collaborate.

## Approval boundary

Reads, including `space_list_members`, run unasked. In a clean, attended
private Chat, routine organization may run unasked: creating a Bot, solo
Group, or solo Board; updating a Bot's name, description, Model, or thinking
level; renaming a Group; subscribing a Group Bot; moving your Bot between
Groups; archiving a Board; or routing a note or Task. So does creating,
granting, or moving your own Bot to your own Computer that still asks before
running. A new Bot's first instructions are initial however set in that Run.
In a Group, Board, or unattended Run, every write asks (a lasting Allow rule
can still answer a routine card). A tainted Run never runs a management write
silently. An Ask rule always wins.

A deletion, changing an existing Bot's instructions, a Group or Board Grant
change, creating a Group with people or public access, a Board naming people,
Bots, or public, or adding or removing a person always asks once and never becomes a lasting rule. So does `space_create_invite`: Never Ask, Allow
rules, and Auto review cannot skip it. So do adding a Computer or SSH
Computer, creating a Bot on, granting, or moving a Bot to an Allow Local
Computer, and ungranting a Computer; Auto review never skips them. A Model or
thinking change cannot be covered by a lasting rule.
For an SSH Computer, call `request_credential(template="ssh",
ephemeral_only=true)`; never put secret material in Chat or arguments.

These tools cannot change Space roles, Bot sharing (the Primary Bot is never
shared directly) or folder grants, full access, Skills, or MCP servers.
Deleting the Space, transferring ownership, making an Admin, changing
another User's password or Authenticator, and reading another User's Chat or
Vault stay with the User: explain the rule or hand the step back with
`present_action`.

## Replicate in natural language

To copy a Bot, Board, or Group into another Space, do not export a file:
describe its name, description, instructions, Grants, and members in plain
words for the receiving Primary Bot to create with `space_create_bot`,
`space_create_board`, or `space_create_group`.
