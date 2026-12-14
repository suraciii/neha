# Board

## Why

Everyday work fits in a Chat. Once an undertaking splits into parallel tracks, spans days, accumulates shared notes, or gathers deliverables, a single stream stops scaling.

## Why this way

- **Opened on demand**: Chat stays the lightweight default so simple requests need zero setup. A Board opens—directly or through a Bot—only when parallel tracks, durable Canvas notes, multi-Bot scheduling, or a shared Library earn their own place.
- **Solo first, shared on demand**: One standalone Board serves both personal projects and shared teamwork, keeping Grants, Canvas, Tasks, per-Task Threads, claimant Bots, and Library together.
- **One Canvas, one Library**: A Board keeps the same single shared Markdown Canvas as a Group instead of inventing multi-document wikis. Multi-file references and produced Pages live in the Board's Library.
- **Full work log in every Task Thread**: Promoting a Thread or creating a Task binds execution to that Task's Thread. Humans follow every step, Handoff, and Subagent without hidden background magic.
- **Archive when done**: Archiving finished Boards keeps the active roster calm while preserving full readable and searchable history and Library items in the Record.

## Principles

- **Context, references, and deliverables live together**: Canvas notes, Tasks, per-Task work logs, uploaded reference Files, and produced Pages and Files stay unified on one Board.
- **Bidirectional Board Library**: Members with `Post` or `Manage` upload reference Files directly to the Board's Library and remove obsolete ones. Bots read Library items and deliver new Pages and Files back to it.
- **One authoritative Task settlement**: A claimed Task NEVER completes while Subagent children are running, waiting on a human, or holding undelivered results. Stopping or failing a binding Run cascades cleanly to all active children without orphans.
- **Cross-Board routing via Primary Bot**: Users can drop stray ideas to their Primary Bot in Chat. It routes Tasks or notes to the right Board without switching views.
- **Explicit claim and dependency order**: Claimant Bots pick up ready Tasks whose dependencies are met; blocked Tasks wait visibly on human input rather than stalling silently.
- **Descriptions are discovery metadata**: A Bot's, Board's, or Group's description is a short index for finding the right place, not the truth. Read the source before acting.
- **Pull before acting**: Before acting on a Board, a Bot reads the Canvas, the Task Thread, and the relevant Library Page instead of relying on a pushed note.
- **One bounded handoff revisit**: A handoff MAY return to a Bot already on its chain once for clarification; a second return is refused.

## User stories

- [S5 · Open a Board when work grows](../USER-STORIES.md#s5--open-a-board-when-work-grows)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
