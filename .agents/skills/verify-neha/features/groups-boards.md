# Groups and Boards

## Sub-features

- `groups-threads`: Creating a Group (`New` -> **New Group**), addressing Bots (`--bot` / `--all-bots`), and replying inside Threads (`--reply-to`).
- `boards`: Creating a Board from one Bots list (every checked Bot joins with Post and claims ready Tasks by default; claiming turns off per Bot under **Advanced** in Board settings), tag filters, and browsing **Boards** / **All Tasks**. A Board is a standalone first-level container: no Group attach or detach exists, and a Group Thread Root promotes its Task onto any Board you may write.
- `task-lifecycle`: Creating or promoting a Group Thread root to a Task (in-place in a plain Group requires an assignee Bot), updating tags/needs/assignee, atomic Bot `task_plan` batches, canceling, and reopening.
- `subagent-settlement`: Holding a claimed Task open until active Subagent children, human waits, and undelivered results settle through `SubagentDelivery` Runs.

## How to get to it (user POV)

- Open **Workspace** beside the account. On a phone, use the stacked layers icon at the bottom right (accessible name **Workspace navigation**). Check that **Boards**, **All Tasks**, **Automations**, and **Plugins** appear in one column. **+ New** gives Group and Board a one-line subtitle when you may create Bots — "Discussion, handoffs, and shared notes" and "Parallel Tasks, documents, and deliverables" — and shows the blocked reason otherwise.
- **Automations** in that menu is the management center: **Filter by Bot** / **All Bots**, an expandable run history, **Pause** / **Resume**, **Run now**, delete, and the **New Automation** and **Ask Bot to change** drafts that open the Bot's Chat with a ready prompt. The Bot panel and sidebar keep only a light preview ("{count} active/paused/failing/completed") with **Manage in Automations**. The entry wears the stacked-layers mark and every row has its own icon; Arrow keys move one row at a time, Home and End reach the first and last row, and Escape returns to the entry. A Group or active Board can also be opened directly from its roster row.
- **All Tasks** and a single Board share the same four-lane task list (**To start**, **In progress**, **Needs attention**, **Completed**). The lanes follow the width of the task area, not the window: at 880 CSS px of lane width the four columns remain, and at 879 they stack with **Needs attention** first and empty groups skipped. On the stacked reading the scrolling list's top edge carries one complete current group title (its count, plus a dropdown that jumps without filtering when more than one reading group is available; a single active group has no dropdown, and a canceled-only list keeps its expanded summary as the sole title); completed and canceled Tasks share one ground of rows with inset dividers, while unfinished Tasks stay separate cards. The **Filter** panel and its active summary sit above the scrolling list on both All Tasks and a Board. A Board's title beside **Back** is a scope menu that switches to **All Tasks**, another readable active Board, or the existing **Boards** directory; on **All Tasks** the same menu shows the current scope and those destinations. With a short title on a wide Board, tabs and actions share the title row. Check a long name and a phone width for wrapping without clipped controls. The description lives in Board information and Board settings, not under the title. A reader who opens a sharing surface sees Board information with the Board's name and owner and no Grant rows. The roster never folds or yields its width for a Task, and the lanes stay beside the roster whether or not a Task card is open.
- Selecting a Task card opens one **Task card** above whichever list is on screen — the lanes, filter, scroll position, and roster do not move. The card shows requests first, then prerequisites and dependents, deliverables, description or work log, and its fixed reply bar; related Tasks and Pages open inside the card with **Back** returning through them before the root Task. Close, Escape, backdrop, or the phone's system Back closes the root card and returns focus to the original card, or to the list when it moved or disappeared. The card's menu offers **View in its Board** for a Board Task and **Open Group Thread** for a Group Task; only that explicit choice changes the list or active Group (for a Group Task it opens the Group Thread; a Group's own root Task card still replies in its Thread).
- Opening a Task from a Board request queue, the Space-wide waiting sheet, Search, a notification, or a direct link keeps that entry's existing landing and return path; a Task card opened from a queue or sheet replaces that step on a phone instead of stacking another. The root Task card is one Back step on a phone; internal related Tasks do not add history steps.
- On **Tasks**, **Canvas**, and **Library**, open **… → Waiting on you**. One locatable request opens its Task directly. Several requests or one without a known Task open the Board queue. Verify that **Board notifications** switches off without clearing requests. Answer the last request: the menu item disappears and the switch stays off. The [Space-wide inbox](attention-digest.md) can still show work from other sources.
- Group rows open the Group conversation; Thread roots promote to Tasks on a chosen Board, which opens with the new Task card. When the Task form has no writable Board and creates the first one, it stays in the form with the new Board selected instead of navigating away.
- The Group header's **…** menu offers **Group settings** (`[data-group-action="settings"]`) to a manager, opening the same sheet for renaming the Group and editing its description.
- At 390px the Task cards keep their tag labels: `@media (max-width: 560px)` wraps them under the meta row instead of hiding them (`BoardLanes.css.test.ts`).
- In a personal Local Space (one Member), **New Group** offers the name, description, and Bots only, and the members sheet lists Bots only; **New Board** and **Board settings** keep name, description, labels, and the Bots list while hiding Users, Everyone, and the public checkbox, and the Board header action reads **Board settings** instead of **Share**. A multi-member Local Space and every Hosted Deployment keep the full collaboration sharing surfaces.
- A Space Owner or Admin on a multi-member Space sees **Copy Space invitation link (outside the Space)** in **Board settings** (for a Board they manage) and in the **Group members** sheet (for a Group they manage); it creates a link that lands the new Member on that Board or Group after joining.
- The Board sharing tab and the Group members sheet name the container and its Owner once, separate **Everyone** from individual Grants, and show each User's effective role (the higher of the individual Grant and Everyone) with the role menu marking the individual Grant. Removing an individual Grant confirms whether the person still has access through Everyone or loses it; removing Everyone preserves individual Grants. Adding a User or Bot previews the default `Post` access first. Archived Boards allow revocations but no additions or role changes. A Group manager edits each Bot's Group subscription (`mentions` / `new_threads`) and revokes it; an ordinary member can remove only a Bot they own or added. The outside invitation explains that the recipient joins the Space first and receives `Post` only if the container is still available and the inviter still manages it when accepted.
- CLI entry points:
  - `neha chat send --group <id> [--bot <name> | --all-bots] [--reply-to <msg>] "<text>"`
  - `neha board create <name> [--bot <name>] [--claimant <name>] [--tag <tag>]`, `neha board list`, `neha board show <id>`, `neha board update <id>`
  - `neha task create --board <id> "<text>" [--bot <name>] [--tag <tag>] [--needs <task>]` (or `--group <id> --bot <name>` for a plain Group), `neha task promote <message>`, `neha task list [--group <id> | --board <id>]`, `neha task cancel <id>`, `neha task reopen <id>`

## Driving it with control-neha

```bash
STATE=/tmp/neha-verify-state.json

node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"

# Verify Board and Task CLI surfaces against the real binary
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- board --help
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- task --help

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Pair live verification with the exhaustive Board claim-chain BFS checker and UI task integration suite:

```bash
cargo test --locked --all-features -p neha-space --lib formal_models::board_claim_chain_settlement_exhaustive_bfs
pnpm --dir ui exec vitest run src/app/App.tasks.test.tsx src/app/App.groups.test.tsx
```

Grant and member-sheet coverage lives in `ui/src/pages/boards/ui/BoardSettingsSheet.test.tsx` and `ui/src/pages/chat/ui/GroupMembers.test.tsx`:

```bash
pnpm --dir ui exec vitest run src/pages/boards/ui/BoardSettingsSheet.test.tsx src/pages/chat/ui/GroupMembers.test.tsx
```

For the deterministic Board lanes layout/scroll/focus gate, run
`just ui-browser-check`. It mounts the real `BoardView` and `AllTasksView`
against static in-memory reads in headless Chromium; it needs no binary or
database and writes evidence outside the repository.

## Gotchas

- `board` is an isolated Tier 3 leaf in `crates/neha-space/src/lib.rs`: only Tier 3 app orchestration (`commands`, `dispatch`, `server`, `space`) may import it, and `board` must not import sibling Tier 3 modules or Vault (enforced by `just check-arch`).
- A `Blocked` Task never jumps directly to `Completed`; `continuation::steps` emits `Step::Claim` before `Step::Settle { state: Completed }`.
- Stopping or failing a binding Run outranks pending human waits and cascades cancellation to all active Subagent children in the claim chain.
