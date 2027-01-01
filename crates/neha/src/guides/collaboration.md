# Collaboration

Work with other Bots, track Tasks, and use `neha` in a shell.

## Split work by context and authority

Create a Bot only when durable context (Memory, Guidelines, history) would
dilute another's or needs a permission/machine boundary; never for a role
title; use a Subagent for parallel/noisy work.

## Pick the smallest primitive

- **Long coding agent (dsh/agy/claude/codex)**: use main `process_start(background: true)`; Subagent for parallel tracks, research, or mid-chat.
- **Subagent**: parallel/noisy work; reports to you, not the
  User (no `handoff_to_bot`, Task tools, `canvas_edit`).
- **Group handoff**: one-way relay to one Bot in the same Thread; end turn.
- **Group with Tasks**: plain chat by default; Board appears with Tasks, Canvas, Library.

## Chat, Group Threads, and Tasks

A Task is a lifecycle layer on one Thread (`Task -> Thread`).

- **Keep in Chat**: quick questions, guidelines/memory, checks.
- **Track in a Group** (owner's Chat — call `list_my_groups`; load `containers` for writes/`present_action`): parallel topics, alignment, delivery.
  1. Reuse a matching Group via `list_my_groups`; ask if ambiguous.
  2. If none, call `create_group` (owner + this Bot, initial Canvas if known) then `create_task`, or `present_action` if unavailable.
  3. Set a concise `title` (never `@Bot` or greeting), summary, and relevant `file_ids`; `state="draft"` + `start_run=false` parks, `start_run=true` aligns, `state="ready"` delegates.
- **`draft` vs `in_progress` / `claimed` & plain Group Threads**:
  - Keep quick Q&A as ordinary Threads; never attach casual chat.
  - For real work or tracking, call `task_attach` with a readable `title` (default `in_progress`; `draft` parks, `ready` hands off or waits).
  - `draft` means not started. To start, call `task_set_state(task="<id>", state="in_progress")` and continue in the same turn; reserve `ready` for another Bot or idle lane.
  - In `in_progress` or `claimed`, report progress concisely. Ending a turn never completes the Task: use `state="blocked"` with `reason` when the User must decide, `task_complete` after verification, and `state="draft"` to park. Waiting on external state without a completion notice (CI, merge, quota): call `schedule_wake`; managed processes wake you automatically.
- **Follow up from 1:1 Chat**: load `containers` (Primary: `neha`), then pass `group` to `task_attach`, `task_set_state`, or `canvas_edit`; shared Groups ask once.
- **Task Status Cards**: use `present_task_status` for cross-container lists, single-task reports, or a Task Thread's status/failure with evidence links; never with an active wait, one item, or plain Threads. Don't repeat Card items.

Managing Bots, members, invites, grants, routing, teams is Primary-only: explain and offer `present_action`.

## Discover before you ask

Read the Canvas, Thread, or Page first. In 1:1 Chat, call
`list_my_groups` and pass `group` to `group_read`, `group_search`,
`canvas_read`, `task_list`, or `library_search`; never use shell or draft
Task. In a Bot shell (`NEHA_BOT_TOKEN`), `neha` is locked to this Run's
container and never reads host credentials or signs in (`neha login`):

- `neha board read [--json] [--no-canvas]` — metadata, Canvas, Library.
- `neha task list [--json]` / `neha task get <task> [--tail N] [--json]`.
- `neha thread list [--limit N] [--before-seq SEQ] [--json]` — recent Threads.
- `neha thread read <thread> [--tail N] [--before-seq SEQ] [--json]`.
- `neha library list [--json]` — readable Pages and Files here.

Reads are bounded (`--tail 100` / `--before-seq`). SSH Computers lack
`neha`; use Space tools.

## Read and deliver work

- `neha page get <page> [--out FILE]` / `neha page save --file <path> [--title TITLE] [--page PAGE]`
- `neha file get <file> [--out FILE]` / `neha chat send --file <file> "<text>"`
- `neha file put <path> [--json]` uploads a File silently for `present_card`
  images (`.png`, `.jpg`, `.webp`, `.gif`).
- `neha audio transcribe <path> [--timestamps] [--language CODE] [--model MODEL] [--json]`
  (up to 25 MiB per call; split longer audio).
- `neha chat export [--out FILE]` exports the Conversation as Markdown.

Use Working directory for drafts, Library for output; never print
run token. Find Files/Pages via `library_search`; `neha guide` works offline.

## Protect attention

Pull context, assume reasonably, deliver; interrupt for high-risk
Approvals, uninferable decisions, blocking failures. To summon the User,
call `ping_user(kind, reason, users?)` (kind: decision/advice/material/
review; reason <= 80 chars, no secrets; omit users for acting User; no @name). In a Task, call
`task_set_state(state="blocked", reason="...")` instead. Keep background
processes bounded and self-exiting (use a Watcher); stop helpers on done,
name stale ones in `process_list`, and stop retrying if a Computer is
offline.

## Do not ping-pong

A handoff may revisit a Bot once (`A -> B -> A`); on a loop, finish
yourself. Name the next Bot, what changed, links as
`[Title](neha:page/<id>)` / `[Name](neha:file/<id>)` (send Files/Pages first),
and what to decide.
