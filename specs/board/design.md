# Board

[product.md](product.md) states what a Board shows and does. This page states the record, scheduling, and recovery boundaries that protect it.

## Authority

Owned by board. A Board depends on [Group](../messaging/group/product.md) for Thread Roots and Grants, on [Bot](../bot/product.md) for the built-in loop, and on [Space](../space/design.md) for the record.

## Laws

1. A Task exists only on a Group Thread Root.
2. `active_run` is the Task's only execution binding.
3. A Task state change and its Run lifecycle effect commit together.
4. The Board schedules only built-in Bots.

## Events

Task has exactly three Events:

| Kind | Data |
| --- | --- |
| `neha.task.created` | Task, Group, Root Message, owner, optional assignee, tags, needs, state |
| `neha.task.updated` | Task, optional assignee, tags, and needs |
| `neha.task.state_changed` | Task, state, optional Run, optional Bot, `by`, optional reason |

`state_changed` carries every state transition and the `active_run` binding. Task has no lease, `epoch`, `claim_token`, or `claim_released` Event.

Board has three Events and Group has one attachment Event:

| Kind | Data |
| --- | --- |
| `neha.board.created` | Board, owner, name, claimants, tags |
| `neha.board.updated` | Board, optional name, claimants, and tags |
| `neha.board.deleted` | Board |
| `neha.group.board_set` | Group, optional Board |

Promoting an existing Root writes `neha.task.created`. The projection presents the Task Card over that Root without rewriting `neha.message.added`.

## Scheduling

The Board module owns scheduling. For a ready Task, an assignee takes priority; otherwise, an attached Board with matching tags chooses one idle claimant with Group `Post`.

The scheduler binds `active_run` and records claimed in the same transaction that queues the Run. The Run uses the Task Root as its source Message, sets `acting = task.owner`, and records `RunOrigin::BoardTask`.

The scheduler creates no fabricated User Message. A Bot-created child Task inherits the parent Run's Acting User as its owner.

A Run of a Task with completed needs reads a pointer line per prerequisite: Task id, Thread id, and the Thread root's preview. The list is rebuilt from the Task for every request, and no prerequisite reply text enters the prompt.

Before dispatch, the Task owner MUST still have Group `Post`. Every completion, failure, stop, or recovery checks `task.active_run == run_id` before it writes.

The Task owner, the Bot's owner, or a User with Group `Manage` MAY stop the Run. The Task owner or a User with Group `Manage` MAY cancel the Task.

## Blocked transitions

| Cause | Same-transaction result |
| --- | --- |
| The active Run posts a Question, Approval (including Space management), Credential request, or Control request Card | Claimed becomes blocked; `active_run` stays bound |
| The Acting User accepts a Control request with Take control | Blocked stays blocked until control ends |
| An authorized User answers or skips a Question (via Card or Message), allows an Approval, saves a Credential request, answers a Control request with Not now, or ends an accepted Control request (including Space restart) | The same Run resumes; blocked becomes claimed |
| An authorized User denies an Approval or declines a Credential request | The Run fails; blocked becomes failed |
| The active Run fails | `active_run` clears; claimed or blocked becomes failed |
| The active Run stops or recovery finds it dead | `active_run` clears; blocked becomes ready |
| The Task is canceled | The Task becomes canceled; `active_run` is canceled |

Every state transition of a bound Task MUST commit `neha.task.state_changed` in the same transaction as its Run or request Event. Passive Take control without a Control request Card (`neha.run.waiting` with `reason = "control"` and no `answer`) pauses the Run without writing `neha.task.state_changed` and leaves the Task claimed.

Control requests are offered and accepted with Take control only when the Acting User owns the Bot's Screen. In a Group, a Credential request or Control request authorizes the Acting User under Group authority rather than direct Bot sharing, and a non-owner Acting User MAY still resolve an existing Control request with Not now.

A blocked Task holds no execution place and has no unattended-request expiry. A Bot cannot release its own binding.

## Filters and recovery

`BoardFilters` contains only `tags: Vec<String>`. Empty tags match every Task; otherwise any matching tag qualifies. The same filter governs the Board view and scheduling.

The Board keeps no wall-clock lease or renewal heartbeat. Run state is the binding, and startup recovery returns a Task whose Run is absent or dead to ready.
