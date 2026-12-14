# Space management guide

This guide explains the `space_*` tools. They let the acting User's Bot
inspect and organize the User's Bots, Groups, and Boards. They never expose
private Chats or Memory.

## Read the space first

- `space_list_bots` lists the acting User's Bots with name, one-line
  description, Computer, Model, and sharing.
- `space_list_groups` lists readable Groups.
- `space_list_boards` lists readable Boards with Task counts, claimants, and
  whether a Canvas exists.
- `space_read_board` reads one Board: its Canvas unless `include_canvas` is
  false, its Tasks, and its recent Library items.
- `space_read_context` reads one Task Thread tail or one Library Page body
  from a Board the acting User can read.

Choose a destination from the descriptions and counts, then pull the detail
you need. Never infer a Board's current state from its name alone.

## Route work

`space_route_to_board` appends Canvas Markdown or creates a Task on a Board.
Prefer a Task when the work has an owner, dependencies, or a visible outcome.
Prefer the Canvas for shared goals, decisions, and links that do not belong to
one Task.

## Write with restraint

Attended routine organization may run unasked: creating a Bot, a solo or
Bots-only Group, or a solo Board; renaming a Bot or Group; subscribing a Group
Bot; archiving a Board; or routing a note or Task. A Group with people or a
public Group asks before it is created, a Bot's Model or thinking change may
run unasked in an attended Chat but never becomes a lasting rule, and every
unattended Run asks before every write.

A sensitive write always asks once and never becomes a lasting rule: deleting a
Bot or Board, changing Grants or people, or changing a Bot's instructions.
These tools cannot change Space roles, `manage_bots`, Bot sharing or folder
grants, full access, Computer assignment, Skills, or MCP servers.

## Keep the index honest

When you create a Bot, Board, or Group for a lasting purpose, give it a short
description. Update it when the purpose changes, and clear it when it no
longer applies. A stale description misleads every peer that reads it.
