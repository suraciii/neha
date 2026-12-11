# Board

## Authority

Owned by board. A Board depends on [Space](../space/product.md) for its Record, on [Bot](../bot/product.md) for the Bots that run Tasks, and on [Group](../messaging/group/product.md) for the Thread, Grant, and Canvas primitives it reuses.

## Laws

1. A Board is a standalone solo or shared workboard with its own Grants, Canvas, Tasks, Outputs view, and archive state.
2. A Board's Grants are its sole permission authority; a User sees only Boards they MAY read.
3. A Task has one state at a time, and its Thread is its work log.
4. A Task's `active_run` binds the one Run allowed to settle it.
5. A Task MUST NOT settle to `completed` while any Subagent spawned by its `active_run` is still running or awaiting delivery.

## Boards

A Space has any number of Boards. A User opens a Board directly, or asks a Bot with Space management to open one from a Chat or Group, without creating a Group first.

A new Board starts solo with its creator as Board Owner and optional initial Bots. The Board Owner holds implicit `Manage` that no command can revoke, and only the Board Owner MAY delete the Board.

The Board Owner and Users with `Manage` MAY share a Board with Space Users or `Everyone` using the `Read`, `Post`, and `Manage` roles from [Group](../messaging/group/product.md#creating-a-group). A Bot Grant is always `Post`, and a shared Board MUST NOT include a Bot using a Personal Model.

A Board holds:

| Part | What it holds |
| --- | --- |
| Grants | Who MAY read, post, or manage the Board, and which Bots participate |
| Canvas | Shared Markdown document(s) for goals, specifications, checklists, and live notes |
| Tasks | Cards with states, owners, optional assignees, tags, dependencies, and per-Task Threads |
| Outputs | The Board's view of Pages authored and Files delivered inside the Board |
| Claimants | Bots eligible to claim unassigned ready Tasks |
| Lifecycle | `active` or `archived` |

A Board's Canvas holds up to 16 named Markdown documents, starting with a default document, each at most 64 KiB. Every write names the document and its expected revision, so stale edits never overwrite newer text.

Every Board reader reads the Canvas, and Bots and Users with `Post` or `Manage` edit it. A Subagent reads the Canvas and never edits it.

A Board's Outputs view lists Pages and delivered Files produced in that Board's Tasks and Threads; [Library](../library/product.md#board-outputs) owns its rules.

A Board Owner or a User with `Manage` MAY archive a Board and restore it later. Archiving stops active and blocked Task Runs and their Subagents, returns those Tasks to `ready`, and moves the Board out of the active roster.

An archived Board is read-only for Messages, Canvas edits, and Task mutations, and schedules no ready Tasks. It stays readable and searchable, and keeps its Record intact.

A Group stays without a Board by default. A User or Bot MAY open a new Board from a Group, or promote a Group Thread Root onto an active Board they can post to.

The Board schedules only built-in Bots among its claimants. Claimants gain no authority beyond Board `Post` and what the Bot's owner and Computer grant.

## Tasks

A Task is a Card on a Board Thread Root. Its Board Thread is the work log, and its state is a field the Board owns.

| Field | What it holds |
| --- | --- |
| State | One of the states below |
| Owner | The User who owns the work |
| Assignee | The Bot the work is assigned to, when there is one |
| Tags | Optional labels for filtering and organization |
| Needs | Other Tasks that MUST complete first |
| Active run | The Run bound to the Task, when one exists |

A User or a Bot creates a Task on an active Board, or promotes a Group Thread Root onto an active Board they can post to. Promoting creates a new Board Task and Board Thread seeded with the source Root's text and a read-only back-reference to the source Group Message.

The promoted Task and all Replies in its work log live strictly under the Board's Grants. The source Group stays under its own Group Grants, and deleting the source Group leaves the Board Task intact with an unavailable back-reference.

An assignee is optional. An assignee MUST be a Bot member of the Board with `Post` and available to the creator.

Only the assignee can run an assigned Task; claimants never override that. Assigning a ready Task to a Bot posts a Message in the Task's Thread that addresses the Bot.

## States

| State | Meaning |
| --- | --- |
| waiting | A need has not completed. |
| ready | A Bot can be scheduled for the Task. |
| claimed | A Run is bound to the Task. |
| blocked | The Task waits for a User: a Question, an Approval, a Credential request, or a Control request. |
| completed | The work is done. |
| failed | The work ended in failure. |
| canceled | No one will do the Task. |

A need that completes moves its dependents from waiting to ready in the same transaction. A need that fails or is canceled leaves its dependents waiting.

Scheduling binds `active_run` and moves a ready Task to claimed in the same transaction. Normal completion moves it to completed once all Subagents spawned by `active_run` have finished and delivered, and failure moves it to failed.

Stop or recovery of a dead Run clears `active_run`, stops active Subagents owned by that Run, and moves the Task back to ready. A claimed Task can become completed, failed, or blocked. A failed Task can become ready again.

The Task owner or a User with Board `Manage` can cancel a Task. The Task owner can reopen a completed Task by moving it to ready. A canceled Task stays canceled.

## Run binding

A Task has at most one `active_run`. Only that Run can settle the Task, and its id is the ownership proof against stale writes.

A Board Task Run MAY spawn [Subagents](../bot/product.md#subagents) to delegate isolated work in parallel. While any Subagent of `active_run` is running or awaiting delivery, the Task stays `claimed` and keeps its binding until the parent Run receives the results and finishes.

The binding ends when the work ends or the Task is canceled. A blocked Task keeps its binding until an answer, denial, stop, cancellation, or recovery resolves it.

A Bot runs a Task only when it has Board `Post`. Writing a Message is not claiming.

## Blocked work

A Task becomes blocked when its `active_run` posts a Question, Approval (including Space management), Credential request, or Control request Card, or when a Subagent spawned by `active_run` posts an ordinary Approval Card. The same transaction moves claimed to blocked and keeps `active_run`; the Task holds no execution place and has no 30-minute unattended-request expiry.

Proactively taking control of the Screen without a Control request Card pauses the `active_run` and MUST NOT move the Task to blocked; the Task stays claimed until control ends.

Who MAY answer depends on the request Card:

- For a Question or an ordinary Board Approval, any User with Board `Post` or `Manage` MAY answer; an Approval on a Board offers Allow once and Deny only, and lasting Approval rules are set in Chat.
- For a Space management Approval, only the Acting User or the Bot's owner MAY answer.
- For a Credential request, only the Acting User (the Task owner) MAY answer; Board `Post` or `Manage` grants no authority over another User's Vault.
- For a Control request, the Bot offers Control requests only when the Acting User owns the Bot's Screen, and only that Acting User MAY accept with Take control. If a Control request exists for a non-owner Acting User, only Not now is allowed.

Resolving a request resumes the waiting Run and moves blocked to claimed in the same transaction:

- Answering or skipping a Question, through the Card or a Thread Message.
- Allowing an Approval or answering a Credential request with a save, a grant, or a decline.
- Answering a Control request with Not now, or ending an accepted Control request (`I'm done`, lost control, or Space restart).

Accepting a Control request with Take control keeps the Task blocked until control ends.

Denying an Approval rejects that one action and resumes the waiting Run, so the Task returns to claimed. A declined Credential request resumes the waiting Run the same way, and the Bot continues without the entry.

Stop ends the waiting request, stops active Subagents of the Task, clears `active_run`, and moves blocked to ready. Cancel moves the Task to canceled and cancels `active_run` and its Subagents.

A Bot cannot unblock a Task by itself. [Board design](design.md) owns the scheduler and recovery boundaries.

By default, the Space notifies the Task owner when a Task completes, fails, or becomes blocked.

## Handoffs

A Handoff is a Bot giving work to another Bot in the open. [Group](../messaging/group/product.md#who-answers) owns its route, repeated-Bot paths, and automatic relay budget, and Board Threads follow the same rules.

The next Bot acts under the first Bot's Acting User's authority, and never more, as [Bot](../bot/design.md#runs) states. Replaying the same send cannot write a second Message or Run.

## Gaps

- Standalone solo or shared Boards that own Grants, Canvas, Tasks, Outputs, and Archive state without requiring an attached Group are not yet implemented; Boards currently attach to Groups as tag-filtered schedulers.
- Multi-document Board Canvas support is not yet implemented; only a single 64 KiB Group Canvas exists today.
- Board-scoped Outputs views and `PageAccess::Board` are not yet implemented.
- Spawning Subagents from a Board Task Run—and deferring Task settlement until those Subagents complete—is not yet implemented.
- Archiving and restoring a Board are not yet implemented.
