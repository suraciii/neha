# Board

## Authority

Owned by board. A Board depends on [Space](../space/product.md) for its Record, on [Bot](../bot/product.md) and [Subagents](../bot/subagent/product.md) for execution, on [Group](../messaging/group/product.md) for shared Thread, Grant, and Canvas primitives, and on [Library](../library/product.md#board-outputs) for Outputs.

## Laws

1. A Board is a standalone solo or shared workboard with its own Grants, Canvas, Tasks, Outputs view, and archive state.
2. Board Grants are a Board's sole permission authority; a User sees only Boards they MAY read.
3. A Task has one state at a time, and its Board Thread is its work log.
4. A Task's `active_run` binds the sole Run allowed to settle it.
5. A Task MUST NOT settle to `completed` while any Subagent spawned by its `active_run` is running or awaiting delivery.

## Boards and Tasks

A Space holds standalone Boards opened directly by a User or through a Bot with Space management without creating a Group first.

- **Grants and Bots**: Creators are Board Owners (irrevocable `Manage`, sole deleter) and share via `Read`, `Post`, `Manage`, and `Everyone` ([Group](../messaging/group/product.md#creating-a-group)). Bot Grants are `Post`, claimants schedule built-in Bots only, and shared Boards MUST NOT include Personal-Model Bots.
- **Canvas and Outputs**: Boards hold up to 16 named Markdown documents (≤ 64 KiB each) with revision-guarded edits (Bots and `Post`/`Manage` edit; Subagents read only). Outputs shows Board Pages and Files ([Library](../library/product.md#board-outputs)).
- **Archiving**: Owner or `Manage` MAY archive and restore a Board. Archiving stops active Runs and Subagents into `ready`, rejects mutations, schedules nothing, and preserves read and search access.
- **Promotion and assignment**: Promoting a Group Thread Root onto an active Board with `Post` creates a Task with a back-reference under Board Grants; deleting the Group leaves the Task intact. Assignees MUST be Board Bots with `Post` available to the creator and override claimants.

## States

```mermaid
stateDiagram-v2
    [*] --> waiting: open needs
    [*] --> ready: no open needs
    waiting --> ready: needs completed
    ready --> claimed: bind active_run
    claimed --> blocked: request Card
    blocked --> claimed: resolved or denied
    claimed --> completed: finishes, 0 pending Subagents
    claimed --> failed: fails
    blocked --> failed: fails
    claimed --> ready: stop, dead, or archive
    blocked --> ready: stop, dead, or archive
    failed --> ready: retry
    completed --> ready: owner reopens
    waiting --> canceled: cancel
    ready --> canceled: cancel
    claimed --> canceled: cancel
    blocked --> canceled: cancel
    failed --> canceled: cancel
```

- **Dependencies and binding**: Completing a need moves dependents to `ready` atomically; failed or canceled needs leave dependents `waiting`. Writing a Message never claims a Task; at most one `active_run` binds ownership, and Subagents hold `claimed` until delivery.
- **Cancel and reopen**: Task owner or Board `Manage` MAY cancel (`canceled` is terminal); only Task owner reopens `completed` to `ready`.

## Blocked work

Posting a Question, Approval (including Space management), Credential, or Control Card from `active_run`—or an ordinary Approval from a child Subagent—moves `claimed` to `blocked` atomically. Blocked Tasks keep `active_run`, hold no execution place, and have no 30-minute unattended expiry; proactive Screen Take control pauses without moving to `blocked`.

| Request Card | Authorized answerers and rules |
| --- | --- |
| Question or ordinary Approval | Any Board `Post` or `Manage` User; Approvals offer Allow once and Deny only |
| Space management Approval | Acting User or Bot's owner only |
| Credential request | Acting User (Task owner) only; Board roles grant no Vault authority |
| Control request | Screen-owning Acting User accepts with Take control; non-owner Acting User MAY choose Not now only |

- **Resuming and control**: Answering or skipping a Question, Allowing or Denying an Approval, answering a Credential request, declining Control, or ending control resumes `active_run` into `claimed` atomically. Accepting Take control keeps `blocked` until control ends; a Bot cannot unblock a Task.
- **Stop, cancel, and notices**: Stop ends the wait, stops Subagents, clears `active_run`, and moves `blocked` to `ready`; Cancel terminates into `canceled`. The Space notifies the Task owner on completion, failure, or blocking.

## Handoffs

[Group](../messaging/group/product.md#who-answers) owns Handoff routing, repeated-Bot paths, and relay budgets for Board Threads. The next Bot acts under the first Bot's Acting User authority and never more ([Bot design](../bot/design.md)), and replay never writes a duplicate Message or Run.

## Gaps

- Standalone solo or shared Boards owning Grants, Canvas, Tasks, Outputs, and Archive state are not yet implemented; Boards currently attach to Groups as tag-filtered schedulers.
- Multi-document Board Canvas support is not yet implemented; only a single 64 KiB Group Canvas exists today.
- Board-scoped Outputs views and `PageAccess::Board` are not yet implemented.
- Archiving and restoring a Board are not yet implemented.
