# Board

## Authority

Owned by board. A Board depends on [Space](../space/product.md) for its Record, on [Bot](../bot/product.md) and [Subagents](../bot/subagent/product.md) for Task execution, on [Group](../messaging/group/product.md) for shared Thread, Grant, and Canvas primitives, and on [Library](../library/product.md#board-outputs) for Outputs.

## Laws

1. A Board is a standalone solo or shared workboard with its own Grants, Canvas, Tasks, Outputs view, and archive state.
2. Board Grants are a Board's sole permission authority; a User sees only Boards they MAY read.
3. A Task has one state at a time, and its Board Thread is its work log.
4. A Task's `active_run` binds the sole Run allowed to settle it.
5. A Task MUST NOT settle to `completed` while any Subagent spawned by its `active_run` is running or awaiting delivery.

## Boards

A Space holds any number of standalone Boards, opened directly by a User or through a Bot with Space management without creating a Group first.

| Part | Holds |
| --- | --- |
| Grants | Who MAY read, post, or manage the Board, and which Bots participate |
| Canvas | Up to 16 named Markdown documents (starting with a default), each up to 64 KiB |
| Tasks | Cards with state, owner, optional assignee, tags, dependencies, and per-Task Threads |
| Outputs | Read-only view of Pages authored and Files delivered inside the Board ([Library](../library/product.md#board-outputs)) |
| Claimants | Built-in Bots eligible to claim unassigned ready Tasks |
| Lifecycle | `active` or `archived` |

- **Ownership and sharing**: A Board starts solo with its creator as Board Owner (irrevocable implicit `Manage`, sole deleter) and optional initial Bots. Board Owner or `Manage` shares with Space Users or `Everyone` via `Read`, `Post`, and `Manage` ([Group](../messaging/group/product.md#creating-a-group)).
- **Bot constraints**: Bot Grants are always `Post`, and a shared Board MUST NOT include a Bot using a Personal Model.
- **Canvas editing**: Every write names the document and expected revision so stale edits never overwrite newer text. All readers read the Canvas, Bots and `Post` or `Manage` Users edit it, and Subagents read only.
- **Archiving**: Board Owner or `Manage` MAY archive and restore a Board. Archiving stops active and blocked Task Runs and their Subagents, returns those Tasks to `ready`, and removes the Board from the active roster.
- **Archived behavior**: An archived Board rejects Messages, Canvas edits, and Task mutations and schedules no ready Tasks. It stays readable and searchable with its Record intact.
- **Groups and claimants**: Groups stay Board-free by default; Users or Bots MAY open a Board or promote a Group Thread Root onto an active Board. Claimants schedule built-in Bots only and gain no authority beyond Board `Post` and owner or Computer Grants.

## Tasks

A Task is a Card on a Board Thread Root whose Thread is its work log and whose state belongs to the Board.

| Field | Holds |
| --- | --- |
| State | `waiting`, `ready`, `claimed`, `blocked`, `completed`, `failed`, or `canceled` |
| Owner | User who owns the work |
| Assignee | Optional Bot assigned to run the Task |
| Tags | Optional labels for filtering |
| Needs | Prerequisite Tasks that MUST complete first |
| Active run | Run bound to the Task, if any |

- **Promotion from Group**: Promoting a Group Thread Root onto an active Board with `Post` access seeds a Board Task and Thread with the source text and a read-only back-reference.
- **Promoted isolation**: The Task and Replies stay strictly under Board Grants while the source Group stays under Group Grants. Deleting the source Group leaves the Task intact with an unavailable back-reference.
- **Assignment**: An optional assignee MUST be a Board Bot with `Post` available to the creator. Only the assignee runs an assigned Task (claimants never override), and assigning a ready Task posts an addressing Message in its Thread.

## States

```mermaid
stateDiagram-v2
    [*] --> waiting: open needs
    [*] --> ready: no open needs
    waiting --> ready: all needs completed
    ready --> claimed: scheduled (bind active_run)
    claimed --> blocked: request Card posted
    blocked --> claimed: resolved or Approval denied
    claimed --> completed: Run finishes, 0 pending Subagents
    claimed --> failed: Run fails
    blocked --> failed: Run fails
    claimed --> ready: stop, dead Run, or archive
    blocked --> ready: stop, dead Run, or archive
    failed --> ready: retry
    completed --> ready: owner reopens
    waiting --> canceled: cancel
    ready --> canceled: cancel
    claimed --> canceled: cancel
    blocked --> canceled: cancel
    failed --> canceled: cancel
```

- **Dependencies**: Completing a need moves dependents from `waiting` to `ready` in the same transaction. A failed or canceled need leaves its dependents `waiting`.
- **Scheduling and settlement**: Scheduling binds `active_run` and moves `ready` to `claimed` atomically, and completion waits until every Subagent spawned by `active_run` finishes and delivers. Stop or dead-Run recovery clears `active_run`, stops active Subagents, and returns the Task to `ready`.
- **Cancel and reopen**: Task owner or Board `Manage` MAY cancel a Task; `canceled` is terminal. Task owner MAY reopen a `completed` Task to `ready`.

## Run binding

A Task holds at most one `active_run`, which proves ownership against stale writes and ends only when the Task settles or cancels. Writing a Message never claims a Task, and a Bot runs a Task only with Board `Post`.

A Board Task Run MAY spawn [Subagents](../bot/subagent/product.md) concurrently. While any child Subagent is running or awaiting delivery, the Task stays `claimed` until the parent receives results and finishes. A `blocked` Task keeps its binding until resolved, stopped, canceled, or recovered.

## Blocked work

A Task moves `claimed` to `blocked` atomically when `active_run` posts a Question, Approval (including Space management), Credential, or Control request Card, or a Subagent posts an ordinary Approval Card. The Task keeps `active_run`, holds no execution place, and has no 30-minute unattended expiry.

Proactive Screen Take control without a Control request Card pauses `active_run` and MUST NOT move the Task to `blocked`; the Task stays `claimed` until control ends.

| Request Card | Authorized answerers and rules |
| --- | --- |
| Question or ordinary Approval | Any User with Board `Post` or `Manage`; Board Approvals offer Allow once and Deny only (lasting rules stay in Chat) |
| Space management Approval | Acting User or Bot's owner only |
| Credential request | Acting User (Task owner) only; Board roles grant no Vault authority |
| Control request | Offered only when Acting User owns Bot's Screen; only that Acting User accepts with Take control (non-owner Acting User MAY choose Not now only) |

- **Resuming to claimed**: Resolving a request resumes the waiting Run and moves `blocked` to `claimed` atomically. This covers Question answers or skips (Card or Thread Message), Approval Allow or Deny (Deny rejects that Action and continues), and Credential saves, grants, or declines.
- **Control request resolution**: Answering a Control request with Not now, or ending an accepted Control request (`I'm done`, lost control, or Space restart), also moves `blocked` to `claimed`. Accepting with Take control keeps the Task `blocked` until control ends.
- **Bot boundary**: A Bot cannot unblock a Task itself. [Board design](design.md) owns scheduler and recovery boundaries.
- **Stop, cancel, and notices**: Stop ends the waiting request, stops active Subagents, clears `active_run`, and moves `blocked` to `ready`; Cancel moves to `canceled` and cancels `active_run` and its Subagents. By default, the Space notifies the Task owner on completion, failure, or blocking.

## Handoffs

[Group](../messaging/group/product.md#who-answers) owns Handoff routing, repeated-Bot paths, and automatic relay budgets, and Board Threads follow the same rules.

The next Bot acts under the first Bot's Acting User authority and never more ([Bot design](../bot/design.md)). Replaying the same send cannot write a duplicate Message or Run.

## Gaps

- Standalone solo or shared Boards owning Grants, Canvas, Tasks, Outputs, and Archive state are not yet implemented; Boards currently attach to Groups as tag-filtered schedulers.
- Multi-document Board Canvas support is not yet implemented; only a single 64 KiB Group Canvas exists today.
- Board-scoped Outputs views and `PageAccess::Board` are not yet implemented.
- Archiving and restoring a Board are not yet implemented.
