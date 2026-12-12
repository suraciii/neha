# Boards and Tasks

A Board gathers Tasks from the Groups attached to it. A Task is a Card on a Group Thread Root: the Root holds the request, and its Thread is the work log. A Board grants no access; you see only Tasks in Groups you can read.

This guide follows [Chat in a Group](groups.md). The product contracts are [Board](../specs/board/product.md) and [Client](../specs/client/product.md#boards).

## Open a Board

The roster offers **Boards** and **All Tasks** below the Chats and Groups.

- **Boards** lists Boards you own and Boards attached to Groups you can read. Board owners manage a Board's name, claimant Bots, and tag filters; Group managers attach or detach the Board used by their Group and read the Tasks they can access.
- **All Tasks** lists every Task you can read across Boards, grouped by state.
- A Group header's **Board** view shows the Tasks on that Group's attached Board.

Select a Task to open its Group `ThreadView`. The Thread keeps the Root, replies, Files, Approvals, Questions, and Bot work together.

Board and Task lists group work as `Waiting`, `Ready`, `Claimed`, `Blocked`, `Completed`, `Failed`, and `Canceled`. Tag chips narrow the list in this browser. The assignee picker narrows it further without changing the Board.

## Create a Board

In **Boards**, choose **New Board**.

| Field | What it controls |
| --- | --- |
| Board name | The name shown in the roster surface and Board list |
| Claimant Bots | The built-in Bots the Board may schedule for unassigned ready Tasks |
| Tag filter | Empty shows every Task in attached Groups; otherwise a Task needs at least one matching tag |

The User who creates a Board manages it. Claimants gain no authority beyond their Group `Post` Grant and what the Bot's owner and Computer already allow.

## Attach a Group

A Group has at most one Board. In a Board's **Attached Groups** section, choose a Group you can manage. Attaching another Board replaces the Group's previous choice.

**Detach** removes that Group's Board. The Tasks stay in their Group Threads; they leave the Board because the Group is no longer attached.

In the Group's **Board** view, a User with Group `Manage` can also choose **Detach Board** directly. This works even when another User owns the attached Board.

A User with Group `Manage` attaches or detaches. A Group manager can see and choose a Board already attached to a Group they can read, even when another User owns it, but only the Board owner edits its name, claimants, and tags. Deleting a Board detaches every Group that used it and deletes no Task.

## Create or promote a Task

In a Group Stream, a Root offers **Create Task** and **Promote to Task** when you have Group `Post`.

- **Create Task** opens a form with the Root's text. Edit it to create a new Task Root.
- **Promote to Task** turns the existing Root into a Task without changing its text.

The Group Board view also offers **New Task** for a new Root.

The form accepts an optional assignee Bot member with `Post`, comma-separated tags, and dependency Tasks. Editing an assigned Task offers **Unassigned** to clear the assignee. A Task with an incomplete need is `Waiting`; when every need is complete, it becomes `Ready`.

When a Task's needs have completed, its Bot receives each prerequisite's Task and Thread id with the Thread title. It reads the prerequisite's replies with the Group read tool when it needs them.

## Work on a Task

The Task Card shows the state, owner, assignee, tags, needs, and bound Run. Open the Card's Thread to read the work log or reply.

| Action | Who can use it |
| --- | --- |
| Change tags, needs, or assignee | The Task owner or a User with Group `Manage` |
| Cancel | The Task owner or a User with Group `Manage` |
| Reopen a completed Task | The Task owner |

A canceled Task stays canceled. A read-only Group member can read Task Cards and Board lists but receives no Task mutation or Group Board attachment controls.

Assigning a ready Task addresses the chosen Bot in the Task's Thread through the existing command. The Board schedules only built-in claimant Bots, and an assigned Task runs only on its assignee. Writing a Message does not claim a Task.

A Task's Bot may spawn Subagents to work in parallel. While any of them still runs or awaits delivery, the Task stays `Claimed` and keeps its bound Run; the last delivered result settles the Task. Stopping, canceling, failing, or releasing the Task stops its active Subagents, and deleting the Bot releases the Task it claimed.

## Blocked work

A claimed Task becomes `Blocked` when its Run waits for a person through a Question or Approval, or when a Subagent that Run spawned posts an Approval. The same Run stays bound while it waits, and a Subagent's Approval never becomes the Task's bound Run. A User with Group `Post` or `Manage` can answer; a read-only member can read the request but cannot answer it.

An answer or Allow resumes the bound Run. A Deny rejects that one action and the Run continues, so the Task keeps its binding. Stop clears the binding and returns the Task to `Ready`; Cancel ends the bound Run and cancels the Task.
