# Group

[product.md](product.md) states observable Group behavior. This page states Record, authority, routing, visibility, and Model-context boundaries.

## Authority

Owned by messaging. Shares Message and Approval contracts with [Messaging](../product.md#messages), relies on [Space](../../space/design.md) for Record and visibility, and delegates Board Runs to [Board](../../board/product.md#blocked-work).

## Laws

1. Replay derives Group authority solely from Grant Events and historical member Events, never from client-supplied fields or global Bot Access.
2. Conversation content and Run diagnostics enforce separate visibility boundaries across live streams, catch-up, and reads.
3. A Message's route and target Run placements commit in one transaction and never change on edit or replay.
4. Grant revocations, leaves, and Group deletion terminate affected Runs in the same transaction that commits the authority change.

## Conversation, Grants, and Canvas

- **Projection and replay**: Chat, Group, and Board Thread are distinct Conversation kinds (`thread_id` derives from `reply_to`). Projections rebuild from Authority Grant Events (legacy member Events replay as `Post`/`mentions`; handshake versions lockstep), Messages retain `run`/`runs`/`mentions`/`all_bots`/`reply_to` and schema-versioned `automation`, and queued Runs carry `settles_command`.
- **Canvas storage**: Canvas lives inline in the Group projection (no Blob, table, or route); lists return `canvas_present` only. Under Group lock, saves verify `expected_revision == N - 1`, returning Conflict on mismatch; `reads_group` gates Canvas search.

## Address and route

The Space resolves explicit ids, unique handwritten User names (all Space Users if public; members if private), `@all` (Group Bots only), and intra-Thread Reply fallback.

- **Validation and locks**: User addresses notify only; target Bots deduplicate in Bot-id order, refusing the entire send if any lacks a Bot Grant. Commands acquire locks in order—approval decisions, Group locks, Bot admit locks, Bot gates, projection—rechecking Grants before committing Message and Runs atomically.
- **Handoff execution**: Handoffs carry root Message, `hop <= 32`, repeatable Bot path, and send command; `handoff_to_bot` resolves id or unique exact Group Bot name (stripping `@`), refusing ambiguity with candidates. Handoff sends lock Group then source and target Bot gates in id order, committing Message and target Run together.
- **Handoff suppression**: After a Run records a Handoff in its Thread, completion MUST suppress trailing reply text until a newer User steer arrives. A later Handoff restores suppression, persisted in Run hot state across cold History eviction and restart.
- **Silent replies**: With `allow_silent: true` and no external side-effect Action, empty replies, `NO_REPLY`, or `.` / `…` MUST end silently, stripping edge `NO_REPLY` tokens around prose. `allow_silent: false` MUST NOT suppress via `NO_REPLY`, and a User steer addressing the Bot revokes silence in hot state.

## Runs, visibility, and Approvals

- **Steers and termination**: Bots queue serially; steers target only a working Run in the same Thread and Acting User. Leaving stops only caller work; Owner deletion stops all Group Runs before appending deletion with former member ids and `was_public`.
- **Visibility split**: Chats enforce `owned_chat` and `reads_chat`; Groups enforce `reads_group`. Diagnostics (`run_show`, Action output, screenshots) stay Acting-User only; non-acting readers receive `neha.group.state_changed` (Group and Thread ids only).
- **Tombstones and deletion**: Deleted-Bot events reach all signed-in Users and store per-Group name tombstones; losing `Read` delivers only revocation. Deletion reaches all Users when `was_public` else former members only; all readers share one Vault-free Approval/Question projection (`Post`/`Manage` answer once-only; `Read` refused).

## Model context

- **Role mapping and isolation**: Acting User Messages enter as instructions, the target Bot's own Messages as assistant output, and others' Messages as author-labeled data blocks. Group Runs replay only their Thread with per-`(Thread, Bot)` compaction, excluding Chat history and `owner`/`user` Memory.
- **Live tools**: `group_read` and `group_search` read the live cursor across readable Threads, rechecking Group Grants without adding Events or tables (absent in Chats). `canvas_read` and `canvas_edit` (lock + revision; Subagents read-only) are named statically without embedding Canvas text so edits never bust the prompt prefix.
