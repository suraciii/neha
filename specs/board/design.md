# Board

[product.md](product.md) states observable Board and Task behavior. This page states the Record, scheduling, Subagent-settlement, and recovery boundaries that enforce it.

## Authority

Owned by board. A Board depends on [Space](../space/design.md) for the Record, on [Group](../messaging/group/design.md) for shared Thread, Grant, and Canvas primitives, and on [Bot](../bot/design.md) and [Subagent](../bot/subagent/design.md) for loop execution and child lanes.

## Laws

1. A Board reuses Group's Grant roles, Thread stream, revision-guarded Canvas, and Approval projection machinery without creating a companion Group roster entry.
2. Every Task state transition commits `neha.task.state_changed` in the same transaction as its Run, request, or archive Event, guarded by `task.active_run == run_id`.
3. At commit time `board::reactor` derives explicit `neha.task.state_changed` Events from `board::continuation` over Hot state, projection, and batch, keeping the binding while any child Subagent runs or awaits delivery. Replay consumes those explicit Events, falling back to `RunFinished` only on legacy pre-reactor records without `subagents_pending`.
4. The Board schedules only built-in Bots and holds no wall-clock lease, `epoch`, or renewal heartbeat; Run and Subagent state form the sole binding.
5. Stopping, canceling, failing, or archiving a Task terminates every active child Subagent in the same transaction or recovery pass.

## Shared foundation

A standalone Board reuses Group's `Read`/`Post`/`Manage`/`Everyone` roles, Thread Root/Reply stream, revision-guarded Canvas, and Approval projection rules from [Group design](../messaging/group/design.md). Solo creation requires no other human member and adds no Group entry to the roster.

Promoting a Group Thread Root creates a Board Thread Root and `neha.task.created` Event with the source Root text and a read-only `(source_group_id, source_message_id)` back-reference. The source Group stays unchanged, and legacy Group-attached Task Roots remain replayable.

## Events

| Kind | Data |
| --- | --- |
| `neha.task.created` | Task, Board (or legacy Group), Root Message, owner, optional assignee, tags, needs, state |
| `neha.task.updated` | Task, optional assignee, tags, needs |
| `neha.task.state_changed` | Task, state, optional Run, optional Bot, `by`, optional reason |

- **No lease Events**: `state_changed` carries every transition and `active_run` binding; Task defines no lease, `epoch`, `claim_token`, or `claim_released` Event.
- **Board lifecycle Events**: Cover creation, updates, Grants, named Canvas document saves with per-document revisions, archiving, and deletion; legacy `neha.group.board_set` Events remain replayable. Archiving stops active and blocked Task Runs and their Subagents in the same transaction.

## Scheduling

The Board module schedules ready Tasks on active Boards only; archived Boards schedule nothing.

- **Selection and binding**: An assignee takes priority; otherwise the Board chooses one idle claimant with Board `Post`. One transaction binds `active_run`, records `claimed`, and queues a `RunOrigin::BoardTask` Run using the Task Root as source Message and `acting = task.owner` without fabricating a User Message.
- **Child Tasks and prerequisites**: A Bot-created child Task inherits the parent Run's Acting User as owner. Each request for a Task with completed needs rebuilds one pointer line per prerequisite (Task id, Thread id, Root preview) without injecting prerequisite replies.
- **Guards and control**: Pre-dispatch verifies the Task owner still holds Board `Post`, and every settlement checks `task.active_run == run_id`. Task owner, Bot's owner, or Board `Manage` MAY stop the Run; Task owner or Board `Manage` MAY cancel the Task.

## Subagent settlement

- **Deferred completion**: When `active_run` spawns Subagents, finishing the current turn does not settle the Task while any child is queued, running, or awaiting delivery. The Task stays `claimed` with `active_run` bound.
- **Delivery and final settlement**: Child delivery resumes `active_run` inside the Task binding instead of starting an unbound Group Run. The Task settles to `completed` only when `active_run` finishes with zero active Subagents and zero undelivered results.
- **Child Approvals**: A child Subagent's ordinary Approval Card blocks the Task without becoming `active_run` and carries no unattended expiry. The Task returns to `claimed` only when no other waiting Run remains in the Thread.
- **Subtree cascade**: Stopping, canceling, or failing a Task terminates every active child Subagent atomically or during recovery, leaving no orphan child lane.

## Blocked transitions

| Cause | Same-transaction result |
| --- | --- |
| `active_run` posts Question, Approval, Credential, or Control Card, or child Subagent posts ordinary Approval Card | `claimed` -> `blocked`; `active_run` stays bound |
| Acting User accepts Control request with Take control | Stays `blocked` until control ends |
| Authorized User answers or skips Question, allows Approval, answers Credential request, declines Control request, or ends accepted control | Waiting Run resumes; `blocked` -> `claimed` |
| Authorized User denies Approval | That Action rejects; waiting Run resumes; `blocked` -> `claimed` |
| Active Run fails | `active_run` clears, child Subagents cancel; `claimed` or `blocked` -> `failed` |
| Active Run stops or recovery finds it dead | `active_run` clears, child Subagents stop; `blocked` -> `ready` |
| Task is canceled | Task -> `canceled`; `active_run` and child Subagents cancel |

- **Passive Take control**: Taking control without a Control request Card (`neha.run.waiting` with `reason = "control"` and no `answer`) pauses the Run without emitting `neha.task.state_changed`, leaving the Task `claimed`.
- **Authority**: Board Credential and Control requests authorize the Acting User under Board authority rather than Bot sharing. Only a Screen-owning Acting User MAY accept Take control, while non-owners MAY choose Not now.
- **No expiry or self-release**: Blocked Tasks hold no execution place, carry no unattended expiry, and cannot be released by a Bot.

## Filters and recovery

- **Filters**: Client tag or assignee filters change display only without affecting scheduling. Legacy `BoardFilters` tag sets on attached Groups remain replayable.
- **Recovery**: Without wall-clock leases, startup recovery holds a `claimed` Task whose bound Run ended while a child Subagent still works or owes delivery. Tasks whose Run and Subagents are absent or dead return to `ready`.

## Gaps

- Standalone Board Events (Grants, Canvas, Outputs, and Archive) are not yet implemented; current storage persists `neha.board.created`, `neha.board.updated`, `neha.board.deleted`, and `neha.group.board_set` with Group-owned Tasks.
