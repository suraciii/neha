# Chat in a Group

[English](groups.md) | [简体中文](zh-CN/groups.md)

A Group is a shared stream for several Users and Bots. Every member reads the same complete history and can use every Bot member. A Bot acts for the User whose request it is working on.

![Product Group conversation with a structured Research Card inside the open Thread](assets/team-group.webp)

This guide follows [Share a Space with other people](users.md), so the Space, its Users, and its Bots already exist. The domain specs are [Messaging](../specs/messaging/README.md), [CLI](../specs/client/cli.md), and [Client](../specs/client/README.md).

## Create a Group

In the browser, choose **New Group** below the Chats in the roster. Name the Group and pick its User and Bot members. The member picker offers Users of the Space and Bots you can use. In a personal Local Space, pick only Bots: the Users and public controls are hidden.

From the CLI, create a Group with the same members:

```bash
neha group create "Project room" --description "Release planning" --user Grace --bot "$BOT_ID"
neha group list
neha group show "$GROUP_ID"
neha group edit "$GROUP_ID" --description "Release planning and rollout"
neha group edit "$GROUP_ID" --name "Launch room"
```

Set `GROUP_ID` to the created Group's id. The creator becomes the Group Owner. A Group holds at most ten Bots.

`--description` is a one-line statement of what the Group is for, shown by `neha group list` and `neha group show`. `neha group edit` changes the name or description later; `--clear-description` removes the description, and the Space refuses an empty one.

Every User member must be allowed to use every Bot member. Share a Bot with those Users before adding it. Adding a User or Bot is refused when it would leave a User without access to a Bot, and the refusal names the missing access.

## Manage members

The Group header's members control opens **Group members**. The sheet names the Group, its Owner, and the **Threads** entry once, then separates **Everyone** (`Read` or `Post`, never `Manage`) from **Individual access** for Users and Bots. A User's row shows the higher of their individual Grant and Everyone, with a short note when Everyone supplies the higher role; the role menu marks the individual Grant, and removing it states whether the person still has access through Everyone or loses access to the Group. Adding a User or Bot previews the target with the default `Post` access before the write, and a new member's role can be changed only after they join. A Bot always holds `Post`; a Group manager changes its **Bot replies** subscription (`Addressed Messages` or `Every new Thread`) or revokes it, while an ordinary member can remove only a Bot they own or added. The Group Owner can never be removed through an individual Grant, and the current User cannot revoke their own individual Grant while Everyone still grants access. In a personal Local Space the sheet lists Bots only and offers **Remove**. A Space Owner or Admin who also manages the Group can copy a one-use outside invitation; the recipient joins the Space first, and receives `Post` only if the Group is still available and the inviter still manages it on acceptance. The record names the member who added each Bot.

| Change | Who can make it |
| --- | --- |
| Add or remove a User | The Group Owner |
| Add a Bot | A member, when every User member can use it |
| Remove a Bot | The Group Owner, the member who added it, or the Bot's owner |

From the CLI, add or remove one member at a time:

```bash
neha group member add "$GROUP_ID" --user Linus
neha group member add "$GROUP_ID" --bot "$SECOND_BOT_ID"
neha group member remove "$GROUP_ID" --user Linus
neha group member remove "$GROUP_ID" --bot "$SECOND_BOT_ID"
```

Set `SECOND_BOT_ID` to another Bot that every User member can use.

When a User loses access to a Bot, that Bot leaves every Group containing that User. The User stays in those Groups, and their history stays.

## Read the stream

A Group shows its Messages oldest first. Every current member reads the same complete record, including Messages sent before that member joined.

The roster row shows the Group's name, member pictures, latest Message, and your state for that Group. In the stream, your Messages sit on the right. Other people and Bots appear on the left. The name, picture, and time identify each Message. Mentioned Bots keep their names in the text.

Select the reply count under a Message to read its Thread. Hover over the count or focus it with the keyboard to preview the latest reply. On a phone, tap the count to open the Thread directly.

Deleting a Bot removes it from the Group, but its Messages stay. The stream shows the Bot's name with a deleted marker, and its Group Files remain readable.

A removed member loses access to the record at once. Adding that member again restores the same complete history and sends no Notifications for old Messages.

Every Group opens on its Messages. While a Group has no Messages, Threads, or Tasks, it stays a plain Group chat with no view switch. Once it has Messages or Threads, a **Chat | Threads** switch appears in the Group header; when it also holds at least one Task, **Board** joins it as **Chat | Threads | Board**. The switch remembers your choice per Group. A Group manager opens **Group settings** from the Group header's **…** menu to change its name or description; the roster row's menu keeps the same sheet. **Threads** is a first-class view: it lists every Thread, including new ones with no replies yet, puts waiting and unread Threads first, and filters all, waiting, joined, or draft Threads. On a wide workspace a Thread opens beside the list; composing at the bottom of Threads starts a new Thread without leaving the view, and folds to a one-line stub while a Thread is open beside it. Each Message links to its Thread, and a reply can quote a particular Message in it.

On a wide workspace, opening a Thread keeps it beside the Group, and the control beside the Thread title expands it while leaving a narrow edge of the Group to return through. When the window or the workspace left for the Chat is too narrow for two panes, the Thread opens in place and Back returns to where you came from. The Group's own composer stays reachable while a Thread is open as a one-line stub that returns to it; while a Question waits for your answer, that Question takes the Thread's composer spot until it is answered or skipped. Closing or switching a Thread keeps its unsent draft, chosen file, mentions, and quoted Message for this visit.

You can track any Group Thread in place as a Task (or [promote a Root Message to a standalone Board](boards.md#create-or-promote-a-task)). The **Chat** view shows no Task cards; Task state and controls live in the **Threads** view, the **Board**, and a Thread's Task bar. Thread badges use plain state names: **Draft**, **Waiting**, **Ready**, **In progress**, **Needs attention**, **Paused**, **Completed**, and **Canceled**; a Task waiting for a reply shows its reason, a Task between Runs reads **In progress** rather than **Completed**, and a Task whose Run you stopped reads **Paused**. In the Group's **Board** view, selecting a Task card opens its full Thread directly with a status bar at the top to move a **Draft** Task to **Ready**, mark an active Task **Completed**, retry a failed Task, reopen a **Completed** Task into **In progress**, return an active Task to **Draft**, open the Task's read-only state history, or edit its title, labels, and assignee.

An **In progress** Task shows whether it is actually running. In **Threads**, a live one reads **Working**. One whose latest Run failed reads **Run failed**, and one with neither live work nor a pending wake for ten minutes reads **Not running · 2h ago**, with the time since its last activity; a **Not running** shortcut and filter appear when any **In progress** Task is idle or failed. In the **Board** view, a card for an **In progress** Task stays in **In progress** and adds **Run failed** or **Not running · 2h ago** when either applies, and **Filter** offers **Not running** under the same condition.

An **In progress** Task whose Run failed, or that has neither live work nor a pending wake for ten minutes, shows **Continue** in its Thread when you can post and its Bot is known; selecting it sends an `@Bot Continue` reply in the Thread and starts a new Run. A Run you stop leaves a quiet **Paused · Work record kept** row in the Thread, with **Continue** when you can post and its Bot is known; a Task bound to that Run reads **Paused**, sits in **Needs attention**, and is never claimed or completed automatically. Continuing it sends the same `@Bot Continue` reply; an unassigned **Paused** Task resumes with **Start** or `neha task set-state "$TASK" ready`.

From a Chat with a Bot, you can open the message menu and choose **Track as Task** to create a Task in a shared Group and jump directly to its Thread, or ask the Bot to track the topic so it creates the Task and posts a clickable Task Card back into the Chat.

A Bot in the Group works in one Thread by default. It can look up the Group's other Threads and search the Group's history on its own, so ask it to check a related Thread and it fetches that Thread itself.

## Files and search

The Group composer accepts a File. Every current member can download it, `neha chat files --group "$GROUP_ID"` lists the Group's Files, and Search finds them by name. A File from another Chat or Group cannot be sent into the Group.

Search also matches Group names. Open the Group from a result to read the complete stream.

`neha group read` prints the Group's Threads from the CLI, and `--thread` prints one Thread's Messages:

```bash
neha group read "$GROUP_ID"
neha group read "$GROUP_ID" --thread "$THREAD_ID" --limit 20
```

A Bot in the Group pulls the same record with its run token, without a sign-in: `neha board read` prints the Group's metadata, Canvas, and Library summary, `neha task list` and `neha task get <task> --tail <n>` read its Tasks and their Threads, and `neha thread read <thread> --tail <n>` reads one Thread. Each command only reads the Container the token is bound to; adding `--json` prints the answer for a script.

## Shared Canvas

Every Group has one Canvas: a Markdown page for goals, specifications, repository links, and live notes. Open **Canvas** in the Group header to read it. Users with `Post` or `Manage` edit it, and every member reads the same document.

The Canvas names its revision and last writer. A save always sends the revision you read; if another member saved first, the client asks you to reload instead of overwriting their text.

From the CLI:

```bash
neha group canvas read "$GROUP_ID"
neha group canvas write "$GROUP_ID" --file plan.md
```

`neha group canvas write` reads the current revision first unless `--expected-revision` names one. Bots in the Group read the Canvas on demand and can edit it with the same revision guard; a Subagent can read it but never edit it.

The Group header shows the same state marks as a Chat. Waiting takes precedence over Working, Working over Unread, and Unread over idle. **Waiting for you** appears only for the User whose request waits; other members see whom the Group waits for.

## Address a Message

The mention picker sends resolved member ids. A handwritten `@Name` resolves only when exactly one current member has that name. An ambiguous handwritten name stays text.

| Form | What it does |
| --- | --- |
| `@Bot` | Addresses that Bot and starts its Run when the name resolves to one Bot |
| `@User` | Notifies that User, starts no Run, and prevents an unaddressed Message from starting a Bot that listens to all Messages |
| `@all` | Addresses every Bot, unless a current member is named `all`; then it names that member |
| Reply to a Bot Message | Addresses that Bot when the Message has no explicit address |
| Reply to a User or unaddressed Message | Names no Bot unless the Message also has an explicit address |

An explicit address takes precedence over a Reply. The picker can still choose every Bot explicitly when a member is named `all`.

The Bot owner can set its Group response mode to `mentions` or `all` in the Bot's settings page; the switch saves at once and is separate from a Group's Bot subscription. In `all`, an unaddressed Message also starts that Bot; an explicit `@User` still starts no Bot. A Bot in `all` can finish silently without an empty Message.

## Several Bots work in parallel

A Bot runs at most one active Run in each Chat and in each Thread inside a Group or Board, while its Runs in different Chats and sibling Threads run in parallel up to the Bot's concurrency limit. Different Bots also work in parallel in the same Group, and their answers appear in the order they arrive. Every Bot answers `@all`.

A Message from any User in a busy Thread queues behind the Bot's active Run in that Thread without stopping it, while a Message that starts a new Thread runs in parallel when the Bot has capacity. Only the Acting User can stop a Run; Group membership gives no other User that authority.

## Approvals in a Group

An Approval appears in the Group where the request was made. Every member sees it; a User with Post or Manage can answer it, and a Read-only User cannot.

A User who can answer sees the action, a redacted summary, and the cautions the Space records. A sensitive value never appears.

Other members see a read-only card with the Bot, tool, cautions, and the User the Approval waits for. They see no action arguments, command summary, directory, or working directory, and they get no answer controls.

In a single-owner private Group, its owner answers with the Chat choices, including **Always allow**. In a shared Group, an Allow covers one action: `--always` is refused, except on a first-use card answered by the machine owner. A lasting Approval rule belongs in your own Chat instead, except the machine owner's first-use answer, which sets that machine's policy. A Deny rejects that one action and the Run continues. [Approvals](approvals.md#answer-in-the-chat) covers the answers.

## Remove a member

Removing a member stops that member's queued and working Runs in the Group and ends their waiting requests. Other members' Runs continue.

The Group Owner removes a User with the members control or:

```bash
neha group member remove "$GROUP_ID" --user Linus
```

## Archive, leave, or delete a Group

A Group manager can archive a Group from its header or roster menu, or from the CLI:

```bash
neha group archive "$GROUP_ID"
neha group restore "$GROUP_ID"
```

Archiving stops active Runs in the Group, pauses Task scheduling, and makes the Group read-only while keeping its Messages, Canvas, and Tasks readable and searchable. Archived Groups appear under the roster's Archived filter and can be restored by a Group manager.

Completed and canceled Tasks in a Group archive automatically after seven quiet days, with no setting to change. Restore an archived Task from the Archived list or by replying in its Thread; Search and inline references mark archived items as archived.

A non-owner member can leave from the Group header or with `neha group leave "$GROUP_ID"`. Leaving stops only that User's Runs and waiting requests in the Group.

The Group Owner can delete the Group from its header or with `neha group delete "$GROUP_ID"`. Deletion asks for confirmation, ends every Run in the Group, and removes the Group and its Files from every current member's surface. The append-only record and File bytes remain for audit.

## Send from the CLI

`neha chat send --group` sends to a Group. Repeat `--bot` for explicit Bot addresses, use `--user` to notify a User, or use `--all-bots` to address every Bot. `--reply-to` supplies a Reply within that Group.

```bash
neha chat send --group "$GROUP_ID" --bot "$BOT_ID" "Review the launch plan."
neha chat send --group "$GROUP_ID" --all-bots "What should we check next?"
neha chat send --group "$GROUP_ID" --user Grace --bot "$BOT_ID" "Grace, ask Scout to review this."
neha chat send --group "$GROUP_ID" --reply-to "$MESSAGE_ID" "Please continue."
```

Set `MESSAGE_ID` to the Group Message you want to reply to.

List Files, search one Group, or set a Bot's response mode with:

```bash
neha chat files --group "$GROUP_ID"
neha search "launch" --group "$GROUP_ID"
neha bot set "$BOT_ID" --response-mode all
```

A Group send follows every Run it starts. Without a terminal, a waiting Approval prints all Run ids and waiting Approval ids, then exits while the Runs continue. With a terminal, the Acting User handles each waiting Approval in turn.

## Bot handoff

A Bot can hand work to another Bot member by sending an ordinary addressed Message through its run token's Message endpoint. The target Bot starts for the same Acting User, and the Group shows the source, target, and place in the chain.

One request has at most four handoffs, and a chain cannot return to a Bot it already visited. The source Bot can end its stage silently after the send; the Space does not stop its Run for it.

Group memory and Group compaction are available in a Group. [Memory](memory.md) covers what the Bot keeps and when it compacts.

## What this does not do yet

- Group working directories are not available; `chat send --group` refuses `--cwd`.
- Sharing a Page with a Group is not available. [Pages](pages.md#share-a-page) covers the available sharing choices.
