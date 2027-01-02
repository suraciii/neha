# Boards and Tasks

[English](boards.md) | [简体中文](zh-CN/boards.md)

A Board is the task-tracking view over a Group's Threads (surfacing on demand once a Group holds Tasks), or a standalone place for Tasks, Threads, one shared Canvas, and a Library of Pages and Files. You can start with just your own Bots and invite people later. A standalone Board has its own Grants: reading a Group does not give anyone access to a separate Board.

![Four-lane Q2 Plan Board highlighting a Waiting on you decision Task](assets/product-board.webp)

The web client and the CLI read the same record: use whichever fits the work. The browser path is shown first, and the CLI examples below use `BOARD`, `TASK`, and `THREAD` for the identifiers the CLI prints. Keep the CLI, browser client, and Space on the same release.

## Use Boards in the browser

Readable Boards sit in the roster beside Chats and Groups. Choose **+ → New Board** to create one. Switch between active and archived Boards with the **Active / Archived** filter in the roster's Boards section.

- **Create and open**: Name the Board, choose the Users and Bots that join it, add labels, and decide whether every Space User may read it. Every Bot you check joins with `Post` and claims ready Tasks by default; a Bot that should only take assigned Tasks has its claiming turned off later in **Board settings**. In a personal Local Space the form has no Users or public option. Selecting the Board in the roster or its list opens it on `Tasks`, beside `Canvas` and `Library`.
- **Answer a request**: Open its Task card or choose **… → Waiting on you** on the Board, even from Canvas or Library. A single request opens its Task directly when the Task is known. For several requests, choose one from the list. The menu entry disappears when none wait for you.
- **Across the Space**: An inbox icon appears beside Search when a request needs your response, a Task can be retried, or a Computer needs an update. It opens **Waiting and progress** for Chats, Groups, and Boards. The sheet counts requests and Task results separately. You can retry a failed Task on an active Board where you can post. Other readable failures appear under **Progress**. Completed Tasks alone do not bring up the icon. You can still open their Files and Pages from the Task or Library. Closing the sheet marks the results it showed as seen without answering requests.
- **Members and Grants**: **Share** opens the Board settings for its Owner or a manager. It changes the name, description, labels, the Bots on the Board, and Grants for Users (`Read`, `Post`, or `Manage`), Bots (`Post`), and Everyone (`Read` or `Post`). The sharing tab names the Board and its Owner once, then separates **Everyone** (`Read` or `Post`, never `Manage`) from **Individual access** for Users (`Read`, `Post`, or `Manage`) and Bots (`Post` only). A User's row shows what they can actually do — the higher of their individual Grant and Everyone — and adds a short note only when Everyone supplies the higher role; the role menu marks the individual Grant, and removing it states whether the person can still read or post through Everyone or loses access to the Board. Adding a User or Bot previews the target with the default `Post` access before it is granted. On the Share tab, adding a Bot grants it `Post` immediately and also turns on claiming ready Tasks, just as choosing it when creating the Board does; turn its claiming off in the **Board settings** tab under **Advanced** if it should only take assigned Tasks. If the Bot joins but automatic claiming cannot be turned on, the Bot stays on the Board and the Share tab says so, pointing you to **Settings → Advanced** to enable it. Adding a Bot on the Share tab does not include other unsaved settings changes; when the **Board settings** tab has no other unsaved edits, closing the sheet needs no discard confirmation, while unsaved name, description, label, or claiming edits there are still confirmed before closing. Archived Boards accept revocations but not additions or role changes. A Space Owner or Admin who also manages the Board can copy a one-use outside invitation; the recipient joins the Space first, and receives `Post` only if the Board is still available and the inviter still manages it on acceptance. The **Advanced** section gives each Bot a **Claims ready Tasks** switch: on means it may pick up unassigned ready Tasks, off means it only takes what is assigned to it. In a personal Local Space, the Board header opens **Board settings** directly and the sheet keeps the name, description, Bots, that claiming section, and labels. A Bot using a Personal Model cannot join a shared Board.
- **All Tasks, Boards, and Task cards**: Tasks read in four lanes — **To start**, **In progress**, **Needs attention**, and **Completed** — with canceled Tasks folded below. The lanes follow the width available to the task list: a wide area keeps four columns, while a narrow area stacks the lanes with **Needs attention** first and skips empty groups. On a narrow area each group's own title is the jump control only while it is the current group and several non-empty groups exist; it carries the group's count and opens the group list, while the other group titles stay static. The current title stays complete at the top of the scrolling task list and paints the desk ground, so no card shows above it and no two operation entries appear while the groups pass. Completed and canceled Tasks read as one continuous ground of rows with inset dividers on a narrow area, each row still one whole target; unfinished Tasks stay separate cards whose name wraps fully, whose dependency reason and dependents sit together under it, and whose executor and source form a second line. Down to a phone's width the Task cards keep their labels, wrapped under the title instead of hidden. **All Tasks** from a Board's scope menu shows every readable Task across Groups and Boards in the same four lanes, with each card naming its source; a single Board keeps its own tabs, **Filter**, and **New Task**. The title beside the Back action opens a scope menu that switches between All Tasks and any readable active Board. A card says only what its state supports: whether you have a request waiting on it, which prerequisite it waits for, that it is ready to claim, that it waits for a reply (showing the Task's reason when one is recorded), that it replied this round and waits between Runs, or that its Run failed; the Bot shows the one working the Task now, otherwise the one assigned. Cards stay compact: a reliable attachment hint is one line of text, while Files and Pages open in the Task card and Library; the overview never invents an attachment it was not given. One **Filter** entry narrows by label or by assigned Bot without changing the list, and keeps its choice while a Task card is open. Its panel and active summary sit above the scrolling task list, so scrolling cannot move the narrowing or its Clear action out of view. Board information and Board settings show the description. A reader sees the Board's name and owner in place of sharing controls. On a phone, Back closes an open request list first. Opening a Task shows one Task card above the list, so the lanes, filter, scroll position, and roster stay in place. The card leads with the requests the Task waits on (an Approval addressed to another member appears read-only), then its direct prerequisites and the Tasks waiting on it, then deliverables, then the Task's description or full work log, where you reply and answer the Question, Approval, Credential, or Control Cards that are yours to answer. The Task owner or a Board manager edits, completes, and cancels a Task, and the owner reopens a completed one into **In progress**. A Task's read-only state history opens from its card or Thread bar. A Group Task opens directly into its Thread with a pinned Task bar so you stay in the conversation; a standalone Board Task opened from All Tasks or from another list stays over that list, and its menu offers **View in its Board**, which is the only choice that changes the list. Close, Escape, backdrop, or a phone's system Back returns to the list and focus where the card was, or to the list when that card moved away; related Tasks and Pages open inside the same card, with Back returning through them before the root Task.
- **Canvas**: Every Board has one shared Markdown Canvas, just like a Group. A `Post` or `Manage` member edits it, and every save names the revision it read, so a lost race reports the conflict instead of overwriting newer text.
- **Library**: Holds both reference Files you upload directly to the Board and Pages and Files produced in it. A `Post` or `Manage` member uploads Files straight into the Library. Pages and Files list as compact rows: a Page opens in the Page viewer from anywhere on its row, a File downloads from its one download action, and a safe image also opens a preview from its thumbnail. The uploader or a Board manager can remove a File from an active Board; the row asks for confirmation first.
- **Archive and delete**: **Archive** stops running Tasks and removes the Board from the active roster; archived Boards stay readable in Search and can be restored from the **Archived** filter in the roster's Boards section. Only the Board Owner deletes a Board.
- **Notifications**: Choose **… → Board notifications** to mute or restore this Board on all your devices. This changes only your notifications. It does not clear unread items or answer requests.

The CLI below names the same operations for scripts and terminal work.

## Create a Board

```sh
neha board create --name Launch --description "Release coordination" --bot Scout --claimant Scout
neha board list
neha board show "$BOARD"
neha board update "$BOARD" --description "Release coordination and rollout"
neha board update "$BOARD" --clear-description
```

`--bot Scout` lets Scout participate. `--claimant Scout` also makes it a candidate for ready Tasks. A worker needs both. Repeat either option for more Bots. Use `--tag ops` to schedule only unassigned Tasks with a matching label; an assigned Task runs only on its assignee. Without tag filters, every label matches.

`--description` is a one-line statement of what the Board is for, and `neha board list` and `neha board show` print it. `neha board update --clear-description` removes it; the Space refuses an empty description.

## Share a Board

```sh
neha board grant set "$BOARD" --user Ada post
neha board grant set "$BOARD" --everyone read
neha board grant list "$BOARD"
neha board grant revoke "$BOARD" --everyone
```

`read` lets someone read the Board. `post` adds Messages, Tasks, and Library Files, and edits the Canvas. `manage` also lets a person change Grants, remove Library Files, archive, or restore the Board. The Owner always has `manage`. A Bot can hold only `post`. Everyone can hold `read` or `post`.

At creation, `--user Ada` grants Ada `post` and `--public` gives all Space Users `read`. A Board with a Personal Model Bot must stay private. Remove that Bot from the Board's Grants and claiming list or choose a shared Model before inviting others.

## Create or promote a Task

```sh
neha task create --board "$BOARD" --title "Release notes" --tag ops "Prepare the release notes"
neha task create --group "$GROUP_ID" --title "Mobile run details" --draft --start-run --assignee Scout "Review the screenshot and propose options"
neha task set-state "$TASK" ready
neha task complete "$TASK"
neha task set-state "$TASK" in_progress
neha task list --board "$BOARD"
neha task show "$TASK"
neha task promote "$GROUP_ROOT" --board "$BOARD"
```

A new Task starts a Thread (or attaches in place to an existing Group Thread) and accepts an optional short `--title` (up to 120 characters, no bare `@mention`). Use `--draft` to park an unstarted Task inside the **To start** lane without claiming it—add `--start-run` to start an immediate alignment reply, or omit it to keep an idea parked. When ready to start a parked Task, move it to `ready` (`neha task set-state "$TASK" ready` or **Start** in the Thread bar) so its assignee or an eligible claimant claims it—or a Bot already working in that Thread can move it directly to `in_progress` (`neha task set-state "$TASK" in_progress`). Ending a Run never completes a Task; it stays **In progress** until a Bot or member marks it complete, a Task in **Needs attention** without a request card returns to **In progress** when you reply in its Thread, and stopping a Task's Run leaves the Task **Paused** until you continue it. A **Paused** Task is never claimed or auto-completed. Give a Task `--needs` for each prerequisite; it waits until all prerequisites complete. An assigned Task runs only on its assignee. An unassigned Task on a Board is claimed by an eligible claimant whose lane on that Task's Thread is idle and whose active Runs are below its concurrency limit, preferring the claimant with the fewest active Runs so work spreads across claimants.

Promotion attaches a Group Thread in place as an `in_progress` Task (one click from the Thread header or root message, or via a Bot's `task_attach`, which accepts `in_progress`, `draft`, or `ready`), keeping all replies and files intact; targeting a separate standalone Board copies the root text into a new Board Thread and keeps a reference to the source while leaving the Group unchanged. In the browser, a Task form with no writable Board to pick can create the first one: saving the new Board returns to the Task form with that Board selected, so the text you typed and the Group you started from stay in place. The new Thread and its replies follow the Board's Grants.

## Follow the work

```sh
neha thread list --board "$BOARD"
neha thread open --board "$BOARD" --bot Scout "Check the release date"
neha thread reply --board "$BOARD" "$THREAD" "Use the Friday build"
neha thread read --board "$BOARD" "$THREAD"
neha run list --board "$BOARD"
neha subagent list --board "$BOARD"
neha question list --board "$BOARD"
```

During a Run the Task stays **In progress** while its Bot or Subagents work. A Question or Approval moves it to **Needs attention** until someone answers. Ending a Run without an explicit completion leaves the Task **In progress** instead of **Completed**; when you stop the Run, the Task becomes **Paused** instead of returning to **In progress**, and is never claimed or auto-completed. A Bot or a member marks it complete only once the work is verified, and a Bot's completion is refused while Subagents, undelivered results, or background processes remain. A Bot that needs a decision without a card marks the Task **Needs attention** with a short reason, and your reply in that Thread returns it to **In progress**; the same reply resumes a **Paused** Task. `neha task cancel "$TASK"` stops the work, including active Subagents. `neha task complete "$TASK"` marks it **Completed**; explicit completion of a **Paused** Task is refused until you continue it. `neha task set-state "$TASK" in_progress` reopens a **Completed** Task without starting a new Run, while `neha task reopen "$TASK"` returns a failed Task to **Ready**. The Task's read-only state history records each change with its time, source, and reason.

An **In progress** Task shows whether it is actually running. A live one reads **Working** in a Group's **Threads** view, a Task card, and a Thread's Task bar. One whose latest Run failed reads **Run failed**. One with neither live work nor a pending wake for ten minutes reads **Not running · 2h ago**, with the time since its last activity. A Board or **All Tasks** card stays in **In progress** and adds **Run failed** or **Not running · 2h ago** when either applies. A **Paused** Task sits in **Needs attention** and reads **Paused** in a Group's **Threads** view, a Task card, and a Thread's Task bar.

An **In progress** Task whose Run failed, or that has neither live work nor a pending wake for ten minutes, shows **Continue** in its Task card and Thread when you can post and its Bot is known; selecting it sends an `@Bot Continue` reply in the Task's Thread and starts a new Run. A **Paused** Task shows **Continue** in its Task card and on the stopped Run's row in its Thread the same way; an unassigned **Paused** Task resumes with **Start** or `neha task set-state "$TASK" ready`. The **Not running** filter appears on demand in Boards and **All Tasks**, and as a shortcut and filter in a Group's **Threads** view; it narrows to **In progress** Tasks that are idle or failed.

While a Run continues in a Task Thread whose Task is still **Draft**, **In progress**, or **Needs attention**, Neha reminds the Bot every 24 Model steps without a Task state change to re-check and update the Task's state.

Inside a Bot's shell the same record is pullable with the Bot's run token, without a sign-in:

```sh
neha board read                     # the Board's metadata, Canvas, and Library summary
neha board read --no-canvas --json
neha task list                      # open Tasks first, then the latest results
neha task get "$TASK" --tail 20     # the Task and the tail of its Thread
neha thread read "$THREAD" --tail 20
```

These commands read the Board or Group the run token is bound to and nothing else: another Board's Task, a Thread of another Container, or a Chat answers `not found`. `--json` prints the same answer for a script. A Bot's shell lists only active Tasks and cannot archive or restore them.

## Canvas and Library

```sh
neha board canvas read "$BOARD"
neha board canvas write "$BOARD" --file plan.md
neha board library list "$BOARD"
neha board library upload "$BOARD" --file brief.pdf
neha board library remove "$BOARD" "$FILE"
neha library pin --board "$BOARD" --page "$PAGE"
neha search release --board "$BOARD"
neha page share "$PAGE" --board "$BOARD"
```

`neha board canvas write` reads the current revision first unless `--expected-revision` names one. If another writer saves first, read the latest revision and retry your edit. A Canvas holds up to 64 KiB of Markdown.

The Library lists the Pages and Files you can read in the Board. `neha board library upload` adds a reference File directly to the Board without posting a Message, and Bots in the Board can inspect the Library with `neha library list`, `neha file get`, and `neha page get`. `neha library pin --board` and `neha library unpin --board` keep one Page (`--page`) or File (`--file`) at the top of the Board's Library for your account on every device; a Board's Library keeps at most 50 of your pins. A Page created in a Board initially follows its Grants. As the Page owner, you can make it private with `neha page share "$PAGE"` and later share it again with its original Board. You cannot use this command to move a Page to another Board.

## Archive or delete

```sh
neha board archive "$BOARD"
neha board list --archived
neha board restore "$BOARD"
```

Archiving stops current Runs and pauses scheduling. You can still read and search the Board. The Owner or a `manage` member can still rename it, revoke its Grants, and restore it; an archived Board cannot receive new Grants or role changes. Only the Owner may delete a Board with `neha board delete "$BOARD"`.

```sh
neha task archive "$TASK"
neha task unarchive "$TASK"
neha task archive-completed "$BOARD"
neha task list --board "$BOARD" --archived only
```

Only a completed or canceled Task can be archived. The Task owner or a manager archives it from its Task card or Thread, or with `neha task archive`; any member who can post restores it from the Archived list or with `neha task unarchive`. A manager archives every archivable completed Task in a Group or Board with `neha task archive-completed`; in a Board, the **Completed** lane also offers **Archive all completed** to a manager. `neha task list --archived only` lists archived Tasks and `--archived include` lists both; the default excludes them. Archiving is refused while the Thread has an active Run or Subagent, a background process set to wake it, a pending wake, or a waiting card.

Completed and canceled Tasks archive automatically after seven quiet days, with no setting to change. Archived Tasks and Threads restore from the Archived list, and a person replying in an archived Thread restores it silently. Search results and inline references mark archived items as archived.
