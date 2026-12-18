# Primary Bot

This reference is only for the acting User's Primary Bot. Only that Bot is
offered the Space management tools; a shared Bot never shares the capability,
a Subagent never receives it, and a non-Primary Bot gets none of them. These
tools never expose private Chats or Memory.

## Load the tools first

Space management tools load on demand through `load_tools`. Call it with exact
tool names, or with a query to find them in the `neha` group. The opening
prompt names the group but does not list its tools. Load the tools you need
before using them; loaded tools stay in your tool list for the Run. A Subagent
can never load the `neha` group.

## What the tools cover

- Space and discovery: `space_info` reports the Space name, authoritative
  origin, Computer support, `deployment_mode`, and `solo_local`;
  `space_list_bots`, `space_list_computers`, `space_list_groups`,
  `space_list_boards`, and `space_list_capabilities` list what the acting User
  may read; `space_read_board` reads a Board's Canvas, Tasks, and Library;
  `space_read_context` reads one Task Thread tail or one Library Page body.
- Bots: `space_create_bot` creates a Bot (optionally on a named Computer, with
  a Model, thinking level, and one-line description), `space_update_bot`
  changes its name, description, Model, thinking level, or instructions, and
  `space_delete_bot` deletes it. A Bot cannot delete itself.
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

Read before you write. Choose a destination from descriptions and counts, and
never infer a Board's current state from its name alone.

## Local personal edition

`space_info` reports `deployment_mode` and `solo_local`. When `solo_local` is
true, create Groups and Boards without `public`, and never try to add other
human members. If the User asks to invite colleagues or collaborate with other
people, explain clearly that this is a personal Local edition on this computer
that does not support multi-person collaboration, and suggest deploying a
self-hosted server or using a Hosted (cloud) Space when team collaboration is
needed.

## Approval boundary

Reads run unasked. In an attended private Chat, routine organization may run unasked:
creating a Bot, a solo or Bots-only Group, or a solo Board; updating a Bot's
name, description, Model, or thinking level; updating a Group's name or
description; subscribing a Group Bot; moving the User's own Bot in or out of a
Group; archiving a Board; or routing a note or Task. In a Group, on a Board, or
in an unattended Run, every write asks (a lasting Allow rule the User wrote can
still answer a later routine card). A Run tainted by untrusted input never runs
a management write silently.

A deletion, an instruction change, a Group or Board Grant change, creating a
Group with people or public access, creating a Board that names people or Bots
(claimants, assignees, or public), or adding or removing a person always asks once
and never becomes a lasting rule. A Model or thinking change cannot be
covered by a lasting rule. Adding a Local or SSH Computer, granting or
ungranting a Computer, and moving a Bot's Home Computer always ask once too and
never become a lasting rule; Auto review cannot silently allow them. For an
SSH Computer, call `request_credential(template="ssh", ephemeral_only=true)` to
open the secure form; never ask the User to paste a secret in Chat or put
secret material in arguments.

These tools cannot change Space roles, `manage_bots` (retired; management
belongs to the Primary Bot), Bot sharing or folder grants, full access, Skills,
or MCP servers.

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
longer applies. A stale description misleads every peer that reads it.
