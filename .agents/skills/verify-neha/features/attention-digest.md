# Attention and digest

## Sub-features

- `space-wide-waiting-sheet`: A compact **Waiting for you** roster entry appears only while requests wait or recent Board Task results are unread, and opens one sheet over Chats, Groups, and Boards. Every row answers in place through the same Cards and commands its own surface uses; the sheet marks the backlog seen when it closes.
- `digest-card`: The Primary Bot's Chat shows at most one collapsible digest card after an absence with at least two waiting or unread items, or when the User asks about progress. New items refresh that same card in place; fewer than two items stay silent and read no Model. The card links the finished Task's Files and Pages and opens the waiting sheet.

## How to get to it (user POV)

- The roster entry sits above the Chat, Group, and Board lists and disappears when nothing waits. Board rows keep their own count of Board requests.
- The sheet groups waiting rows by Chat, Group, or Board and lists recent finished Board Tasks under **Recently finished**. Approval, Question, Credential, and Takeover cards answer in place; a failed Task offers **Retry**.
- The digest card sits between the Primary Bot's stream and composer. It is not a Chat Message: folding hides its body, dismissing marks the backlog seen, and **Handle N items** opens the sheet. A new Task result while the card is open updates the same card.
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
cargo nextest run --locked --all-features -p neha-space attention_digest
```

## Gotchas

- The digest watermark lives in the Space process's memory: a restart forgets what was marked seen. The new process anchors a baseline at the Record cursor it replayed at startup, so outcome Tasks that last changed before startup stay hidden and only Tasks that finish while the process runs appear; a result completed before a restart is not replayed. No Event or table backs it. Only one Space process owns a Space (Local file lock, PostgreSQL leases with fencing), so the baseline belongs to that active process and a failover hides pre-failover results and loses the old watermark.
- The digest lists at most eight recent outcomes; a Task counts only for its owner, not for every User who can read a shared Board.
- The summary Model receives only waiting counts, Board names, Task titles, and terminal states; Thread text, File names, Page titles, Chat bodies, and Vault values never enter the assist input. With no Model or on timeout the deterministic summary is used.
- The compact roster entry is the only entry point; there is no permanent Inbox navigation, and a zero-item Space shows neither the entry nor the sheet.
