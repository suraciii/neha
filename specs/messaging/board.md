# Board

## Why

Everyday work fits in a Chat. Once an undertaking splits into parallel tracks, spans days, accumulates shared notes, or gathers deliverables, a single stream stops scaling.

## Why this way

- **Opened on demand**: Chat stays the lightweight default so simple requests need zero setup. A Group stays pure conversation when it has no Tasks and shows its Board view once Tasks exist; standalone Boards keep the same model.
- **Draft before delegation**: Every Task binds 1:1 to a Thread Root with an optional readable title. A `draft` Task sits in Backlog without auto-claim or auto-completion until moved to `ready`.
- **Pause after a User Stop**: Stopping a Run ends that execution, not the Task. A Task-bound Run stopped by a User leaves the Task `paused` until the User resumes it; the Board never re-claims the stopped work, and active children cascade cleanly.
- **Archive when done**: Archiving finished Groups and Boards keeps the active roster calm while preserving full readable and searchable history and Library items in the Record. An individual finished Task or Thread can be archived out of the default workspace while staying readable; a human reply quietly restores it, and automatic archival can build on this.

## Principles

- **Context, references, and deliverables live together**: Canvas notes, Tasks, per-Task work logs, uploaded reference Files, and produced Pages and Files stay unified on one Board.
- **Bidirectional Board Library**: Members with `Post` or `Manage` upload reference Files directly to the Board's Library and remove obsolete ones. Bots read Library items and deliver new Pages and Files back to it.
- **One authoritative Task settlement**: A claimed Task NEVER completes while Subagent children run, wait on a human, or hold undelivered results; a normal Run end never completes it. Only explicit completion enters `completed`; an unfinished Task settles into in-progress, or `paused` after a User Stop with no other active Run.
- **No orphaned children**: Stopping or failing a binding Run cascades cleanly to all active children without orphans.
- **Cross-Board routing via Primary Bot**: Users can drop stray ideas to their Primary Bot in Chat. It routes Tasks or notes to the right Board without switching views.
- **Explicit claim and dependency order**: `draft` Tasks stay in Backlog until moved to `ready`. Claimant Bots pick up `ready` Tasks whose dependencies are met; `blocked` Tasks wait visibly on human input, and `paused` Tasks wait for the User to continue and are never auto-claimed.
- **In-place Thread attachment and Chat Task Cards**: `task_attach` binds a Group Thread as a Task in place without copying replies. Creating a Group Task from a Chat posts a clickable `task_ref` Card back to that Chat.
- **Descriptions are discovery metadata**: A Bot's, Board's, or Group's description is a short index for finding the right place, not the truth. Read the source before acting.
- **Pull before acting**: Before acting on a Board, a Bot reads the Canvas, the Task Thread, and the relevant Library Page instead of relying on a pushed note.
- **One bounded handoff revisit**: A handoff MAY return to a Bot already on its chain once for clarification; a second return is refused.

## Gaps

- The `paused` Task state is specified but not yet implemented.

## User stories

- [S5 · Open a Board when work grows](../USER-STORIES.md#s5--open-a-board-when-work-grows)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
