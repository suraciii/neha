# Board

[product.md](product.md) states observable Board and Task behavior. This page states Record, scheduling, Subagent-settlement, and recovery boundaries.

## Authority

Owned by board. A Board depends on [Space](../space/design.md) for the Record, on [Group](../messaging/group/design.md) for shared Thread, Grant, and Canvas primitives, and on [Bot](../bot/design.md) and [Subagent](../bot/subagent/design.md) for loop execution and child lanes.

## Laws

1. A Board reuses Group's Grant roles, Thread stream, revision-guarded Canvas, and Approval projection machinery without creating a companion Group roster entry.
2. Every Task state transition commits `neha.task.state_changed` in the same transaction as its Run, request, or archive Event, guarded by `task.active_run == run_id`.
3. At commit time `board::reactor` derives explicit `neha.task.state_changed` Events from `board::continuation` over Hot state, projection, and batch, keeping the binding while any child Subagent runs or awaits delivery. Replay consumes those explicit Events, falling back to `RunFinished` only on legacy pre-reactor records without `subagents_pending`.
4. The Board schedules only built-in Bots and holds no wall-clock lease, `epoch`, or renewal heartbeat; Run and Subagent state form the sole binding.
5. Stopping, canceling, failing, or archiving a Task terminates every active child Subagent in the same transaction or recovery pass.

## Shared foundation and scheduling

- **Group reuse and promotion**: Standalone Boards reuse Group roles, Threads, Canvas, and Approval projections ([Group design](../messaging/group/design.md)) without a companion Group. Promoting a Group Thread Root stores a read-only `(source_group_id, source_message_id)` back-reference without changing the Group; legacy Group-attached Boards stay replayable.
- **Claiming and binding**: Active Boards schedule ready Tasks with assignees over idle built-in `Post` claimants. One transaction binds `active_run`, records `claimed`, and queues a `RunOrigin::BoardTask` Run (`acting = task.owner`) on the Task Root without fabricating a User Message.
- **Authority and membership guards**: Pre-dispatch verifies the Task owner still holds Board `Post`, and every settlement checks `task.active_run == run_id`. Bot-created child Tasks inherit their parent Acting User; owner, Bot's owner, or `Manage` MAY stop Runs, and owner or `Manage` MAY cancel Tasks.
- **Prerequisite context**: Each request for a Task with completed needs rebuilds one pointer line per prerequisite (Task id, Thread id, Root preview) without injecting prerequisite replies.

## Subagent settlement

- **Deferred completion**: Finishing `active_run`'s turn MUST NOT settle the Task while any child Subagent is queued, running, or awaiting delivery; `active_run` stays bound.
- **Delivery and settlement**: Child delivery resumes `active_run` inside the Task binding (never an unbound Group Run); completion settles only with zero active Subagents and zero undelivered results.
- **Child Approvals and cascade**: A child Subagent's ordinary Approval Card blocks the Task without becoming `active_run` and without unattended expiry, returning to `claimed` only when no waiting Run remains. Stopping, canceling, failing, or archiving terminates every active child Subagent atomically or on recovery.

## Block, recovery, and filter boundaries

- **Passive Take control**: Taking control without a Control request Card pauses the Run without emitting `neha.task.state_changed`, leaving the Task `claimed`. Board Credential and Control requests authorize the Acting User under Board authority rather than Bot sharing.
- **Recovery and filters**: Without wall-clock leases, startup recovery holds a `claimed` Task while a child Subagent still works or owes delivery, returning Tasks with dead Runs and Subagents to `ready`. Client tag or assignee filters affect display only and never scheduling.

## Gaps

- Standalone Board Events (Grants, Canvas, Outputs, and Archive) are not yet implemented; current storage persists `neha.board.created`, `neha.board.updated`, `neha.board.deleted`, and `neha.group.board_set` with Group-owned Tasks.
