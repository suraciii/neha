# Attention and digest

## Sub-features

- `space-wide-waiting-sheet`: A compact roster entry appears only while requests wait or recent Board Task results are unread, and opens one sheet over Chats, Groups, and Boards. The roster entry and sheet share one action projection (`ui/src/shared/lib/domain/attentionGroups.ts`) with the Primary Bot's digest card. Rows group by action — **Waiting on you**, **Can retry**, **Progress**, and **Completed** — with each group's own count and the source inside the row. A failed Task is retryable only while its active Board or Group lets this User post; a readable failed Task that cannot be retried stays under **Progress** with **Open task**, and an unreadable result drops on refresh. Completed Tasks count once per Task even with several Files or Pages and keep their File download/open or Page viewer actions. Every row answers in place through the same Cards and commands its own surface uses. `data-mark-seen` appears beside **Completed** only when the batch has completed outcomes and no failed ones; the sheet still marks only the shown batch up to its highest shown cursor when it closes.
- `digest-card`: The Primary Bot's Chat shows at most one collapsible digest card after an absence with at least two waiting or unread items, or when the User asks about progress. New items refresh that same card in place; fewer than two items stay silent and read no Model. Its expanded body follows the same projection order — waiting, retryable, progress if present, then completed — and waiting or retryable rows open the same waiting sheet. Completed deliverables stay limited to four direct File and Page entries from completed Tasks, never from failed ones. The folded header names the most important real group and its own count, never a mixed backlog total.

## How to get to it (user POV)

- The roster entry sits above the Chat, Group, and Board lists and disappears when nothing waits. It reads **{count} waiting for you** with **{count} to retry** beside it when both exist, **{count} to retry** when only retryable work remains, **Recent completions** when only finished Tasks remain, and **Recent progress** when only unreadable-action failures remain. Board rows keep their own count of Board requests.
- The sheet title is **Waiting and progress**. Its groups are **Waiting on you**, **Can retry**, **Progress**, and **Completed**, each with its own count and an empty group hidden. Approval, Question, Credential, and Takeover cards answer in place; a failed Task offers **Retry** only when the current authority allows reopening it, with **Open task** always available while it is readable. **Mark seen** is shown beside **Completed** only without failed results; closing the sheet, dismissing the digest, or pressing a phone's Back acknowledges the displayed batch up to its highest `seq`. Opening the sheet, folding it, opening a Page, or navigating to a Task does not acknowledge anything.
- The digest card sits between the Primary Bot's stream and composer. It is not a Chat Message: folding hides its body, dismissing marks the backlog seen, and waiting or retryable rows open the same sheet. A new Task result while the card is open updates the same card. The trigger and `digest_snapshot` call stay unchanged; grouping adds no model request or new snapshot.
- Commands: `attention_list` carries `recent_outcomes` and `digest_seen_at`; `digest_snapshot` reads the card's counts and summary; `digest_ack` writes the process-local watermark.

## Driving it with control-neha

```bash
STATE=/tmp/neha-verify-state.json

node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"

# The real browser entry and the empty-state quiet check.
node .agents/skills/verify-neha/control-neha.mjs smoke --state "$STATE" --evidence-dir /tmp/neha-verify-evidence --browser

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Recorded coverage entry points:

```bash
pnpm --dir ui exec vitest run src/app/App.attention.test.tsx
pnpm --dir ui exec vitest run src/app/shell/BoardRequestsSheet.test.tsx src/shared/lib/domain/attentionGroups.test.ts
cargo nextest run --locked --all-features -p neha-space attention_digest
```

## Gotchas

- The digest watermark lives in the Space process's memory: a restart forgets what was marked seen. The new process anchors a baseline at the Record cursor it replayed at startup, so outcome Tasks that last changed before startup stay hidden and only Tasks that finish while the process runs appear; a result completed before a restart is not replayed. No Event or table backs it. Only one Space process owns a Space (Local file lock, PostgreSQL leases with fencing), so the baseline belongs to that active process and a failover hides pre-failover results and loses the old watermark.
- The digest lists at most eight recent outcomes; a Task counts only for its owner, not for every User who can read a shared Board.
- The summary Model receives only waiting counts, Board names, Task titles, and terminal states; Thread text, File names, Page titles, Chat bodies, and Vault values never enter the assist input. With no Model or on timeout the deterministic summary is used.
- The compact roster entry is the only entry point; there is no permanent Inbox navigation, and a zero-item Space shows neither the entry nor the sheet. The shared projection keeps `attentionEntries` in their authoritative order and deduplicates Task outcomes by real Task identity and newest `seq`; `BoardTaskOutcome` has no owner field, so retryability is decided from the container's current Grants and the server still checks the Task owner.
