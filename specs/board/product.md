# Board

## Authority

Owned by board. A Board depends on [Group](../messaging/group/product.md) for its Tasks and Handoffs, and on [Bot](../bot/product.md) for the built-in Bots that run them.

## Laws

1. A Task lives on one Group Thread Root, and a Board holds no Task of its own.
2. A Board grants no access; a User sees only the Tasks they can read.
3. A Task has one state at a time.
4. A Task's `active_run` binds the one Run allowed to settle it.

## Boards

A Space has any number of Boards. A Board has a name, claimant Bots, and persistent tag filters. A Group MAY attach to at most one Board.

A User with Group `Manage` attaches or detaches a Board. The User who creates a Board manages it.

A Board shows a Task when its Group is attached, the Task matches the Board's filters, and the User can read the Group.

| Tags | Tasks shown and eligible for scheduling |
| --- | --- |
| Empty | Every Task in an attached Group |
| Nonempty | Tasks with any matching tag |

The Board persists only `tags` as a filter. A client MAY narrow its view by assignee without changing the Board.

The Board schedules only built-in Bots among its claimants. Claimants gain no authority beyond Group `Post` and what the Bot's owner and Computer grant.

## Tasks

A Task is a Card on a Group Thread Root. Its Thread is the work log, and its state is a field the Board owns.

| Field | What it holds |
| --- | --- |
| State | One of the states below |
| Owner | The User who owns the work |
| Assignee | The Bot the work is assigned to, when there is one |
| Tags | Optional labels a Board can filter by |
| Needs | Other Tasks that MUST complete first |
| Active run | The Run bound to the Task, when one exists |

A User or a Bot creates a Task Thread or promotes an existing Group Root Message. The Root's text stays unchanged, and its Thread becomes the work log.

An assignee is optional. An assignee MUST be a Bot member of the Task's Group with `Post` and available to the creator.

Only the assignee can run an assigned Task; the claimants never override that.

Assigning a ready Task to a Bot posts a Message in the Task's Thread that addresses the Bot.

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

Scheduling binds `active_run` and moves a ready Task to claimed in the same transaction. Normal completion moves it to completed, and failure moves it to failed.

Stop or recovery of a dead Run clears `active_run` and moves the Task back to ready. A claimed Task can become completed, failed, or blocked. A failed Task can become ready again.

The Task owner or a User with Group `Manage` can cancel a Task. The Task owner can reopen a completed Task by moving it to ready. A canceled Task stays canceled.

## Run binding

A Task has at most one `active_run`. Only that Run can settle the Task, and its id is the ownership proof against stale writes.

The binding ends when the work ends or the Task is canceled. A blocked Task keeps its binding until an answer, denial, stop, cancellation, or recovery resolves it.

A Bot runs a Task only when it has Group `Post`. Writing a Message is not claiming.

## Blocked work

A Task becomes blocked when its `active_run` posts a request Card waiting for a User: a Question, an Approval (including Space management Approvals), a Credential request, or a Control request. The same transaction moves claimed to blocked and keeps `active_run`; the Task holds no execution place and has no 30-minute unattended-request expiry.

Proactively taking control of the Screen without a Control request Card pauses the `active_run` and MUST NOT move the Task to blocked; the Task stays claimed until control ends.

Who MAY answer depends on the request Card:

- For a Question or an ordinary Group Approval, any User with Group `Post` or `Manage` MAY answer.
- For a Space management Approval, only the Acting User or the Bot's owner MAY answer.
- For a Credential request, only the Acting User (the Task owner) MAY answer; Group `Post` or `Manage` grants no authority over another User's Vault.
- For a Control request, the Bot offers Control requests only when the Acting User owns the Bot's Screen, and only that Acting User MAY accept with Take control. If a Control request exists for a non-owner Acting User, only Not now is allowed.

Resolving a request resumes the same `active_run` and moves blocked to claimed in the same transaction:

- Answering or skipping a Question, through the Card or a Group Message.
- Allowing an Approval or answering a Credential request with a save, a grant, or a decline.
- Answering a Control request with Not now, or ending an accepted Control request (`I'm done`, lost control, or Space restart).

Accepting a Control request with Take control keeps the Task blocked until control ends.

Denying an Approval rejects that one action and resumes the `active_run`, so the Task returns to claimed. A declined Credential request resumes the `active_run` the same way, and the Bot continues without the entry.

Stop ends the waiting request, clears `active_run`, and moves blocked to ready. Cancel moves the Task to canceled and cancels `active_run`.

A Bot cannot unblock a Task by itself. [Board design](design.md) owns the scheduler and recovery boundaries.

By default, the Space notifies the Task owner when a Task completes, fails, or becomes blocked.

## Handoffs

A Handoff is a Bot giving work to another Bot in the open. [Group](../messaging/group/product.md#who-answers) owns its route, repeated-Bot paths, and automatic relay budget.

The next Bot acts under the first Bot's Acting User's authority, and never more, as [Bot](../bot/design.md#runs) states. Replaying the same send cannot write a second Message or Run.
