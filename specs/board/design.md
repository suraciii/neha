# Board

[product.md](product.md) states what a Board shows and does. This page states the record, scheduling, and recovery boundaries that protect it.

## Authority

Owned by board. A Board depends on [Space](../space/design.md) for the record, on [Group](../messaging/group/design.md) for the shared Thread, Grant, and Canvas primitives it reuses, and on [Bot](../bot/design.md) for the built-in loop and Subagent lifecycle.

## Laws

1. A Board owns its Grants, Canvas, Tasks, Outputs projection, claimants, and lifecycle without duplicating Group's Thread or Grant machinery.
2. `active_run` is the Task's only execution binding.
3. A Task state change and its Run lifecycle effect commit together.
4. A Task MUST NOT settle to `completed` while any Subagent spawned by `active_run` remains active or undelivered.
5. The Board schedules only built-in Bots.

## Shared foundation

A standalone Board reuses the same Grant roles (`Read`, `Post`, `Manage`, `Everyone`), Thread Root/Reply stream, revision-guarded Canvas, and Approval projection rules as [Group](../messaging/group/design.md). Solo creation requires no other human member and creates no separate Group entry in the roster.

Promoting a Group Thread Root onto a standalone Board creates a new Board Thread Root and `neha.task.created` Event seeded with the source Root's text and a read-only `(source_group_id, source_message_id)` back-reference without modifying the source Group. Legacy Group-attached Task Roots remain readable on replay.

## Events

Task has three Events:

| Kind | Data |
| --- | --- |
| `neha.task.created` | Task, Board (or legacy Group), Root Message, owner, optional assignee, tags, needs, state |
| `neha.task.updated` | Task, optional assignee, tags, and needs |
| `neha.task.state_changed` | Task, state, optional Run, optional Bot, `by`, optional reason |

`state_changed` carries every state transition and the `active_run` binding. Task has no lease, `epoch`, `claim_token`, or `claim_released` Event.

Board lifecycle Events cover creation, updates, Grants, named Canvas document saves with per-document revisions, archiving, and deletion; legacy `neha.group.board_set` Events remain readable for replay. Archiving stops active and blocked Task Runs and their Subagents in the same transaction.

## Scheduling

The Board module owns scheduling for active Boards; an archived Board schedules no Task. For a ready Task, an assignee takes priority; otherwise, the Board chooses one idle claimant with Board `Post`.

The scheduler binds `active_run` and records claimed in the same transaction that queues the Run. The Run uses the Task Root as its source Message, sets `acting = task.owner`, and records `RunOrigin::BoardTask`.

The scheduler creates no fabricated User Message. A Bot-created child Task inherits the parent Run's Acting User as its owner.

A Run of a Task with completed needs reads a pointer line per prerequisite: Task id, Thread id, and the Thread root's preview. The list is rebuilt from the Task for every request, and no prerequisite reply text enters the prompt.

Before dispatch, the Task owner MUST still have Board `Post`. Every completion, failure, stop, or recovery checks `task.active_run == run_id` before it writes.

The Task owner, the Bot's owner, or a User with Board `Manage` MAY stop the Run. The Task owner or a User with Board `Manage` MAY cancel the Task.

## Subagent settlement

When a Board Task's `active_run` spawns one or more Subagents, finishing the current turn does not settle the Task while any child Subagent is queued, running, or awaiting delivery. The Task stays `claimed` with `active_run` bound while Subagents run.

When a child Subagent finishes, its delivery resumes the Task's `active_run` in the same Task binding instead of starting an unbound Group Run. The Task settles to `completed` only when `active_run` finishes with zero active Subagents and zero undelivered child results.

Stopping or canceling a Board Task MUST stop or cancel every active Subagent spawned by `active_run` in the same transaction or recovery pass, leaving no orphan child lane running after settlement.

## Blocked transitions

| Cause | Same-transaction result |
| --- | --- |
| `active_run` posts a Question, Approval (including Space management), Credential request, or Control request Card, or a child Subagent posts an ordinary Approval Card | Claimed becomes blocked; `active_run` stays bound |
| The Acting User accepts a Control request with Take control | Blocked stays blocked until control ends |
| An authorized User answers or skips a Question (via Card or Message), allows an Approval, answers a Credential request, answers a Control request with Not now, or ends an accepted Control request (including Space restart) | The waiting Run resumes; blocked becomes claimed |
| An authorized User denies an Approval | That action is rejected and the waiting Run resumes; blocked becomes claimed |
| The active Run fails | `active_run` clears and child Subagents cancel; claimed or blocked becomes failed |
| The active Run stops or recovery finds it dead | `active_run` clears and child Subagents stop; blocked becomes ready |
| The Task is canceled | The Task becomes canceled; `active_run` and its child Subagents cancel |

Every state transition of a bound Task MUST commit `neha.task.state_changed` in the same transaction as its Run or request Event. Passive Take control without a Control request Card (`neha.run.waiting` with `reason = "control"` and no `answer`) pauses the Run without writing `neha.task.state_changed` and leaves the Task claimed.

Control requests are offered and accepted with Take control only when the Acting User owns the Bot's Screen. In a Board, a Credential request or Control request authorizes the Acting User under Board authority rather than direct Bot sharing, and a non-owner Acting User MAY still resolve an existing Control request with Not now.

A blocked Task holds no execution place and has no unattended-request expiry. A Bot cannot release its own binding.

## Filters and recovery

A client MAY filter a Board's view by tag or assignee without changing the Board's scheduling. Legacy `BoardFilters` tag sets on attached Groups remain supported during replay.

The Board keeps no wall-clock lease or renewal heartbeat. Run state—together with any active Subagents bound to `active_run`—is the binding, and startup recovery returns a Task whose Run and Subagents are absent or dead to ready.

## Gaps

- Standalone Board Events (Grants, Canvas, Outputs, and Archive) are not yet implemented; current storage persists `neha.board.created`, `neha.board.updated`, `neha.board.deleted`, and `neha.group.board_set` with Group-owned Tasks.
- Board Task Subagent lifecycle binding (holding settlement until Subagents deliver and cascading Task stop/cancel to child lanes) is not yet implemented.
