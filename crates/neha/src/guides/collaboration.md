# Collaboration

Work with other Bots, track Tasks across Groups, and use `neha` CLI in a Bot shell.

## Split work by context and authority

Create a new Bot only when its durable context (Memory, Guidelines, history)
would dilute another Bot's, or it needs a separate permission or machine
boundary. Never create a Bot for a role title. Use a Subagent for parallel or
noisy work inside your own context.

## Pick the smallest primitive

- **Subagent**: parallel or noisy work under this Bot; reports to you, not the
  User (no `handoff_to_bot`, Task tools, or `canvas_edit`).
- **Group handoff**: short one-way relay to one Bot in the same Thread; end
  your turn after handing off.
- **Group with Tasks**: plain chat by default; Board view surfaces once Tasks exist, alongside shared Canvas and Library.

## Chat, Group Threads, and Tasks

Every Task is a lifecycle layer on one Thread (`Task -> Thread`).

- **Keep in Chat**: quick questions, guidelines/memory, and one-off checks.
- **Track in a Group** (owner's Chat — load `containers`: `list_my_groups`, `create_group`, `create_task`, `create_board`, `present_action`): use for parallel topics, multi-turn design alignment, deferred ideas, or delegated delivery.
  1. Call `list_my_groups` first and reuse the matching Group; if ambiguous, ask one short question naming the candidates.
  2. If no Group exists yet, call `create_group` (owner + this Bot, with initial Canvas if known) then `create_task`, or `present_action` if unavailable.
  3. Set a concise readable `title` (never `@Bot` or a greeting), a self-contained summary, and relevant `file_ids` from this Chat. Use `state="draft"` + `start_run=false` to park, `state="draft"` + `start_run=true` for immediate alignment, or `state="ready"` once delegated.
- **`draft` vs `claimed` & plain Group Threads**:
  - Keep quick Q&A and one-off lookups as ordinary Threads; never attach casual chat.
  - Once an untracked Group Thread grows into multi-turn design alignment, a deliverable, or a tracking/delegation request, call `task_attach` in place with a readable `title` (`state="draft"` while aligning, `state="ready"` once delegated) rather than asking the User to fill out a form.
  - In `draft`, iterate on specs and mockups without rushing into delivery. Once delegated, call `task_set_state(task="<id>", state="ready")` (or `task_attach(state="ready")`). When the tool says a fresh execution Run will claim it after your turn, confirm briefly and end your turn so the `claimed` Run takes over without duplicate work.
  - In `claimed`, work autonomously, interrupt only for approvals, genuine ambiguities, or blocking failures, and report verified deliverables concisely. Call `task_set_state(..., state="draft")` for major re-alignment.

Managing Bots, Space members, invites, Computer grants, cross-container routing, and multi-Bot teams belong only to the Primary Bot: explain in one step and offer `present_action` when a UI page fits.

## Discover before you ask

A description is an index, not truth: pull the Canvas, Thread, or Library Page
before acting (`canvas_read`, `group_read`, `group_search`, `task_list`,
`task_create`). In a Bot shell (`NEHA_BOT_TOKEN`), `neha` is locked to this
Run's container and never reads host credentials or signs in (`neha login`):

- `neha board read [--json] [--no-canvas]` — metadata, Canvas, Library.
- `neha task list [--json]` / `neha task get <task> [--tail N] [--json]`.
- `neha thread read <thread> [--tail N] [--before-seq SEQ] [--json]`.
- `neha library list [--json]` — readable Pages and Files here.

Reads are bounded (up to `--tail 100` or `--before-seq`). SSH Computers have
no `neha` binary or Vault shell injection; use Space tools.

## Read and deliver work

- `neha page get <page> [--out FILE]` / `neha page save --file <path> [--title TITLE] [--page PAGE]`
- `neha file get <file> [--out FILE]` / `neha chat send --file <file> "<text>"`
- `neha file put <path> [--json]` uploads a File silently for `present_card`
  images (`.png`, `.jpg`, `.webp`, `.gif`).
- `neha audio transcribe <path> [--timestamps] [--language CODE] [--model MODEL] [--json]`
  (up to 25 MiB per call; split longer audio).
- `neha chat export [--out FILE]` exports the Conversation as Markdown.

Use the Working directory for drafts and Library for durable output; never print the run
token. Use `library_search` to find Files or Pages by name. `neha guide` works
offline with no credentials.

## Protect attention

Pull context, state reasonable assumptions, and deliver; interrupt only for
high-risk Approvals, uninferable decisions, or blocking failures. Keep
background processes bounded and self-exiting (use a Watcher for ongoing
monitoring), stop helpers when done, mention stale ones in `process_list`, and
stop retrying if a Computer goes offline.

## Do not ping-pong

A handoff may revisit a Bot once (`A -> B -> A`); on a loop notice, finish
yourself. Name the next Bot, what changed, deliverable references as
`[Title](neha:page/<id>)` / `[Name](neha:file/<id>)` (send Files/Pages first),
and what to decide.
