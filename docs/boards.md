# Boards and Tasks

A Board is a standalone place for Tasks, Threads, Markdown documents, Pages, and Files. You can start with just your own Bots and invite people later. A Board has its own Grants. Reading a Group does not give anyone access to a Board.

Use the CLI and Space together at [protocol version 31](building.md). The examples below use `BOARD`, `TASK`, and `THREAD` for the identifiers the CLI prints.

## Create a Board

```sh
neha board create --name Launch --bot Scout --claimant Scout
neha board list
neha board show "$BOARD"
```

`--bot Scout` lets Scout participate. `--claimant Scout` also makes it a candidate for ready Tasks. A worker needs both. Repeat either option for more Bots. Use `--tag ops` to schedule only unassigned Tasks with a matching label; an assigned Task runs only on its assignee. Without tag filters, every label matches.

## Share a Board

```sh
neha board grant set "$BOARD" --user Ada post
neha board grant set "$BOARD" --everyone read
neha board grant list "$BOARD"
neha board revoke "$BOARD" --everyone
```

`read` lets someone read the Board. `post` adds Messages and Tasks and saves Canvas documents. `manage` also lets a person change Grants and archive or restore the Board. The Owner always has `manage`. A Bot can hold only `post`. Everyone can hold `read` or `post`.

At creation, `--user Ada` grants Ada `post` and `--public` gives all Space Users `read`. A Board with a Personal Model Bot must stay private. Remove that Bot from the Board's Grants and claimant list or choose a shared Model before inviting others.

## Create or promote a Task

```sh
neha task create --board "$BOARD" --tag ops "Prepare the release notes"
neha task list --board "$BOARD"
neha task show "$TASK"
neha task promote "$GROUP_ROOT" --board "$BOARD"
```

A new Task starts a Thread. Give it `--needs` for each prerequisite. It waits until all prerequisites are complete. An assigned Task runs only on its assignee. An unassigned Task waits for an eligible claimant to become idle.

Promotion copies the text of a Group Root Message into a new Board Thread and keeps a reference to the source. The Group is unchanged. The new Thread and its replies follow the Board's Grants.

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

A Task stays claimed while its Bot or its Subagents are working. A Question or Approval can block the Task until someone answers. `neha task cancel "$TASK"` stops the work, including active Subagents. `neha task reopen "$TASK"` returns a completed or failed Task to ready.

## Canvas and outputs

```sh
neha board canvas save "$BOARD" --doc Overview --file plan.md --expected-revision 0
neha board canvas read "$BOARD" --list
neha board canvas read "$BOARD" --doc Overview
neha board outputs "$BOARD"
neha search release --board "$BOARD"
neha page share "$PAGE" --board "$BOARD"
```

Each document has a separate revision. Start at zero for a new document. If another writer saves first, read the latest revision and retry your edit. Names are case-insensitive, and the first spelling is kept. A Board holds up to 16 documents of 64 KiB each.

Outputs lists the Pages and Files you can read. A Page created in a Board initially follows its Grants. As the Page owner, you can make it private with `neha page share "$PAGE"` and later share it again with its original Board. You cannot use this command to move a Page to another Board.

## Archive or delete

```sh
neha board archive "$BOARD"
neha board list --archived
neha board restore "$BOARD"
```

Archiving stops current Runs and pauses scheduling. You can still read and search the Board. The Owner or a `manage` member can still change its Grants or name, and restore it. Only the Owner may delete a Board with `neha board delete "$BOARD"`.
