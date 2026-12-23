# Library search, pins, Page search, and `library_search`

PR 3 live-verifiable surface (schema 58 / protocol 43).

## Signals

- **Global Search Pages**: `Cmd/Ctrl+K` or the Search entry renders a `Pages` group for Pages whose title matches the query. The server applies `can_read_page` before returning a row; a Page whose source Chat/Group is gone still appears if its ACL admits the reader. The Browser client has no extra "includes Pages" chip. `neha search <words> --kind page` prints the same Page rows and accepts `--kind message|file|page|bot|group|board|canvas`.
- **Opening a Page result**: a Chat/Group Page opens in that conversation's viewer (wide screens use the PR 2 docked split); a Board Page opens the Board's Library overlay; a Page whose Chat, Group, and Board are gone opens the shell-level viewer. The Chat open request is one-shot and scoped to its conversation; it swaps an open Page and closes a covering sheet first.
- **Library search**: Before a Bot delivers a Page or File, check that its Library explains what belongs there without showing search or type filters. A User upload alone does not count. Deliver a Page or File and check that search and filters appear. An unmatched search or type filter keeps the controls available. A failed read offers retry. Search matches loaded Page titles and File names case-insensitively. Clearing it restores the current type's groups. A Board keeps search in its toolbar.
- **Pins**: `library_pin_set { scope, item_kind: "file" | "page", item_id, pinned }` stores the caller's pin in `library_pins` (SQLite/PG, schema 58), scope = Bot or Board id, at most 50 pins per user and scope. `page_library` and `board_library` return `pins: LibraryPinKey[]` filtered to items still visible to the reader; Board Library fetches every visible pinned Page and File independently of the regular list window, so pins never disappear past the 200-item page. Pinning validates the scope and item visibility; unpinning needs no visibility. The Bot sidebar and Board Library optimistically toggle and roll back with a Banner error; the old `neha.library.pins:<account>:<bot>` localStorage key is migrated once on first open and removed. On a Board the pin button is a sibling of the row control and the Pinned group sits above Pages/Files.
- **Pagination**: `board_library` accepts optional `pages_cursor`/`files_cursor`/`limit` and returns `next_pages_cursor`/`next_files_cursor`; the Board Library offers **Load more** for the unpinned groups while the Pinned group stays complete. `search` accepts an optional `before` cursor for message and file results and returns `next_cursor`; the Search dialog offers **Load more** instead of stopping at the first 100. Existing callers that omit cursors see the previous shape plus the new optional cursor fields.
- **Bot `library_search`**: built-in read-only `RECORD_NAMES` tool (79 total tools, 10 record tools). Parameters: optional `query` (≤256 bytes), optional `kind: all|file|page`, optional `limit` 1–20 (default 10). It returns metadata only (id, kind, title, media_type?, size?, version?, chat_id, at) for the Bot's own Pages in the Run's current Conversation/Board and the Files in that scope (a Board's delivered and uploaded reference Files; a Chat/Group's delivered Files). A shared Group or Board hides `OwnerOnly`/`People` Pages and exposes only container-wide Pages the acting user reads; other Conversations, deleted containers, and unreadable Pages never appear. It is approval-free, recorded via `MemoryAnswered`, replayed, and hidden from the visible action trace. `docs/tools.md` and `collaboration.md` document it.
- **CLI**: `neha library pin --bot <id> --page <id>` (or `--board`, `--file`) and `neha library unpin ...`; add `--json` to print the answer. `neha page list --bot <id> --json` and `neha board library list <id> --json` include `pins`.

## Entry points

- Global Search UI and routing: `ui/src/pages/search/ui/{SearchDialog,SearchFilters,SearchPage}.tsx`, `ui/src/app/model/route.ts`, `ui/src/app/App.tsx`, `ui/src/pages/chat/model/pageOpen.ts`, `ui/src/pages/chat/ui/ChatView.tsx`.
- Library UI: `ui/src/pages/chat/ui/BotLibrary.tsx`, `ui/src/pages/chat/model/library.ts`, `ui/src/pages/boards/ui/BoardLibrary.tsx`, `ui/src/pages/boards/ui/BoardView.tsx`, `ui/src/shared/lib/domain/boards.ts`.
- Server/read: `crates/neha-space/src/commands/search.rs`, `commands/page.rs`, `commands/admission.rs`, `crates/neha-record/src/{store,state}`, `crates/neha-record-sql/src/store/{reads,auxiliary,handle,sqlite,postgres}.rs`, schema `crates/neha-record-sql/src/{schema.rs,postgres/schema.rs}`, `eng/chaos-baseline.lock`.
- Bot tool: `crates/neha/src/tool.rs`, `crates/neha-loop/src/tools.rs`, `crates/neha-bot/src/run/{action,journal}.rs`, `crates/neha-bot/src/run/auto_review/mod.rs`, `crates/neha-space/src/commands/runs/summary.rs`, `crates/neha/src/guides/collaboration.md`.
- CLI: `crates/neha-app/src/cli/{search,pages}.rs`.

## Verify-neha recipe

Search for two Messages with the same author in one Chat and two similarly named Files sent with them. Check that each group names its source once, the full File names remain distinguishable, and each option still announces its origin. Repeat with another Chat or author and check each row for the correct source. Arrow to a result and press Enter to verify its destination.

For Global Search, send six Messages containing the same phrase. Attach a File whose name contains the phrase to the last Message. Search for the phrase and press Enter without moving the selection: the last Message opens. Repeat and use the arrow keys to select **More messages**. Enter expands the group and selects the first newly visible Message. Choose **With a File** and check that Files now precede Messages. On a phone, open the scope picker and go Back: the search stays open. Choose a scope that excludes the matches, then **Clear filters**. The words stay and the matches return.

1. Launch a fresh Local state (`control-neha.mjs launch --binary ... --ui ui/dist`) and run `setup-owner`. Install `scripts/e2e` dependencies in the worktree used as the script's repo root (or point it at a worktree that has Playwright).
2. Sign in, create a Bot, ask it to create a Page and send a File through the real Bot shell (the first-use Local Computer consent is answered once); the mock Model calls `shell`, then later `library_search` with no approval.
3. Confirm `neha search "Q3" --kind page` prints the Page; press `Cmd/Ctrl+K`, search, click the `Pages` row, and check `.page-viewer--docked` appears with the composer still visible.
4. Open the Bot's Library, pin the Page, filter by the File name, then verify `neha page list --bot <bot> --json` lists the pin. Open a **fresh browser context**, search for the Bot, open its Library, and confirm the same item shows **Unpin**.
5. Create a Board and upload a File with the real CLI; search for the Board, open its Library tab, filter the File, pin it, and confirm `neha board library list <board> --json` lists the File pin. With more than 200 Board items, pin an older Page/File and confirm it still appears in the Pinned group and that **Load more** fetches the next page.
6. Ask the Bot to find its Page and File in the Library; verified by the mock request carrying `library_search` and the tool result containing both titles with no `[data-approval]`.

## Gotchas

- A Local Computer's first shell action raises the first-use consent card; answer it before expecting a Page Card.
- Re-running a verification script against an already-used Local home registers another provider with the old mock port; start from a fresh `control-neha.mjs` launch state (or clean providers) after a failed attempt.
- Roster Chat rows are not reliably rendered after returning from a Board in this environment; use Global Search for the Bot name to reopen its Chat in automation. Fresh-context sign-in likewise opens the Primary Bot first.
- `neha bot list` lists the Primary Bot first: parse the line containing the test Bot name before taking its UUID.
- `store.search_pages` uses a SQLite/PG title prefilter for ASCII and uncased (CJK) needles; only a cased non-ASCII needle falls back to the caller's `fold_search_text` check over the chat/time window, so a title with an uppercase non-ASCII letter (for example `Übersicht`) is never missed.
- Do not edit `specs/` for this feature without human confirmation; the user-visible contract lives in `docs/pages.md`, `docs/boards.md`, `docs/quickstart.md`, and `docs/tools.md`.
- Search cursors follow the existing newest-first order (`seq`/id keyset), not a separate timestamp order; Board pins are re-checked against reader visibility before being returned.
