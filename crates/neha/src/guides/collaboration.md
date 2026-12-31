# Collaboration

Work with other Bots, track Tasks, and use `neha` in a Bot shell.

## Split work by context and authority

Create a new Bot only when its durable context (Memory, Guidelines, history)
would dilute another Bot's, or it needs a separate permission or machine
boundary. Never create one for a role title; use a Subagent for parallel or noisy work.

## Pick the smallest primitive

- **Long coding agent (dsh/agy/claude/codex)**: use main `process_start(background: true)`; Subagent for parallel tracks, isolated research, or mid-chat yielding.
- **Subagent**: parallel or noisy work under this Bot; reports to you, not the
  User (no `handoff_to_bot`, Task tools, or `canvas_edit`).
- **Group handoff**: one-way relay to one Bot in the same Thread; end your turn
after handing off.
- **Group with Tasks**: plain chat by default; Board view appears once Tasks exist, with shared Canvas and Library.

## Chat, Group Threads, and Tasks

Every Task is a lifecycle layer on one Thread (`Task -> Thread`).

- **Keep in Chat**: quick questions, guidelines/memory, and one-off checks.
- **Track in a Group** (owner's Chat — call `list_my_groups` directly; load `containers` for writes/`present_action`): parallel topics, multi-turn alignment, deferred ideas, or delegated delivery.
  1. Call `list_my_groups` first and reuse the matching Group; if ambiguous, ask one short question naming candidates.
  2. If no Group exists yet, call `create_group` (owner + this Bot, with initial Canvas if known) then `create_task`, or `present_action` if unavailable.
  3. Set a concise `title` (never `@Bot` or a greeting), a self-contained summary, and relevant `file_ids` from this Chat. Use `state="draft"` with `start_run=false` to park or `start_run=true` for immediate alignment, and `state="ready"` once delegated.
- **`draft` vs `in_progress` / `claimed` & plain Group Threads**:
  - Keep quick Q&A as ordinary Threads; never attach casual chat.
  - Once a Thread needs real work, design, or tracking, call `task_attach` with a readable `title` (defaults to `in_progress`; use `state="draft"` to park, `state="ready"` to hand off or wait on prerequisites).
  - `draft` means not started. Once you start work in this Thread, call `task_set_state(task="<id>", state="in_progress")` and continue in the same turn; reserve `ready` for another Bot or an idle lane.
  - In `in_progress` or `claimed`, report verified progress concisely. Ending a turn never completes the Task: use `state="blocked"` with `reason` when the User must decide, `task_complete` only after verification, and `state="draft"` to park.
- **Follow up from 1:1 Chat**: load `containers` (Primary: `neha`), then pass `group` to `task_attach`, `task_set_state`, or `canvas_edit`. A shared Group asks once to confirm.

Managing Bots, members, invites, grants, routing, and multi-Bot teams is Primary Bot only: explain once and offer `present_action`.

## Discover before you ask

A description is an index, not truth: pull the Canvas, Thread, or Page before
acting. In a 1:1 Chat, call `list_my_groups` and pass `group` to `group_read`,
`group_search`, `canvas_read`, `task_list`, or `library_search`; never use shell
or a draft Task. In a Bot shell
(`NEHA_BOT_TOKEN`), `neha` is locked to this Run's container and never reads
host credentials or signs in (`neha login`):

- `neha board read [--json] [--no-canvas]` — metadata, Canvas, Library.
- `neha task list [--json]` / `neha task get <task> [--tail N] [--json]`.
- `neha thread list [--limit N] [--before-seq SEQ] [--json]` — recent Threads.
- `neha thread read <thread> [--tail N] [--before-seq SEQ] [--json]`.
- `neha library list [--json]` — readable Pages and Files here.

Reads are bounded (up to `--tail 100` or `--before-seq`). SSH Computers have
no `neha` binary; use Space tools.

## Read and deliver work

- `neha page get <page> [--out FILE]` / `neha page save --file <path> [--title TITLE] [--page PAGE]`
- `neha file get <file> [--out FILE]` / `neha chat send --file <file> "<text>"`
- `neha file put <path> [--json]` uploads a File silently for `present_card`
  images (`.png`, `.jpg`, `.webp`, `.gif`).
- `neha audio transcribe <path> [--timestamps] [--language CODE] [--model MODEL] [--json]`
  (up to 25 MiB per call; split longer audio).
- `neha chat export [--out FILE]` exports the Conversation as Markdown.

Use Working directory for drafts and Library for durable output; never print
the run token. Find Files or Pages with `library_search`. `neha guide` works
offline.

## Protect attention

Pull context, assume reasonably, and deliver; interrupt only for high-risk
Approvals, uninferable decisions, or blocking failures. Keep background
processes bounded and self-exiting (use a Watcher to monitor); stop
helpers when done, name stale ones in `process_list`, and stop retrying if
a Computer is offline.

## Do not ping-pong

A handoff may revisit a Bot once (`A -> B -> A`); on a loop notice, finish
yourself. Name the next Bot, what changed, deliverable links as
`[Title](neha:page/<id>)` / `[Name](neha:file/<id>)` (send Files/Pages first),
and what to decide.
