# Group

[product.md](product.md) states observable Group behavior. This page states the Record, authority, routing, visibility, and Model-context boundaries that protect it.

## Authority

Owned by messaging. A Group shares Message and Approval contracts with [Messaging](../product.md#messages), relies on [Space](../../space/design.md) for the Record and Event visibility, and delegates Board Run rules to [Board](../../board/product.md#blocked-work).

## Laws

1. Replay derives Group authority solely from Grant Events and historical member Events, never from client-supplied fields or global Bot Access.
2. Conversation content and Run diagnostics enforce separate visibility boundaries across live streams, catch-up, and reads.
3. A Message's route and target Run placements commit in one transaction and never change on edit or replay.
4. Grant revocations, leaves, and Group deletion terminate affected Runs in the same transaction that commits the authority change.

## Conversation boundary

Chat, Group, and Board Thread are distinct Conversation kinds; a Conversation reference names one and owns only their shared stream and access boundary.

- **Group projection**: Rebuilds from `neha.group.created`, `neha.group.grant_set`, `neha.group.grant_revoked`, and `neha.group.bot_subscription_set` without trusting client-supplied owner or adder fields.
- **Thread derivation**: Chats have no Thread; a Group Message without `reply_to` is its own Root, and the projection derives `thread_id` from `reply_to` without storing a separate field.

## Grants

A Grant pairs a `GroupPrincipal` with ordered `GroupRole` (`Manage` > `Post` > `Read`). Group Owner holds irrevocable `Manage`, Bots hold `Post` only, and `Everyone` covers Users at `Read` or `Post`.

- **Resolution and isolation**: Effective User role is `max(User Grant, Everyone)` with no deny rule or second authority. Group commands check Group Grants; revoking global Bot Access writes no Group Grant change and ends no Group Run.
- **Historical replay**: `neha.group.member_added` and `neha.group.member_removed` replay as `Post` Grant changes while new writes emit Grant Events. Replayed Bot members default to `mentions`, ignoring legacy global `response_mode`.

## Events

| Kind | Class | Data |
| --- | --- | --- |
| `neha.group.created` | Authority | Group, Group Owner, name |
| `neha.group.grant_set` | Authority | Group, principal, role |
| `neha.group.grant_revoked` | Authority | Group, principal |
| `neha.group.bot_subscription_set` | Authority | Group, Bot, subscription |
| `neha.group.member_added` | Authority | Group, User or Bot member, adder |
| `neha.group.member_removed` | Authority | Group, User or Bot member, remover |
| `neha.group.deleted` | Authority | Group, deleting owner, former member ids, `was_public` |
| `neha.group.canvas_saved` | Authority | Group, revision, Markdown content |
| `neha.bot.deleted` | Authority | Bot, deleting owner, affected Group ids |

- **Message and queue fields**: `neha.message.added` retains legacy `run`, adds `runs`, `mentions`, `all_bots`, and `reply_to`, and carries event-v4 `automation` (id and write-time name snapshot). `neha.run.queued` adds `settles_command` (default true for legacy records; false for new Chat sends settling on Message append).
- **Versions**: Group Grant and subscription Events are Authority Events. Record schema and command protocol advance together, refusing older clients at handshake rather than exposing partial Groups.

## Canvas

The Canvas is one inline value in the Group projection (revision, ≤ 64 KiB Markdown, timestamp, last writer) with no Blob, table, or HTTP route.

- **Reads**: Group lists return `canvas_present` without the body; `group_show` fetches the body on open.
- **Revision guard**: Under the Group lock, saves verify `expected_revision` equals projected `N - 1` before appending revision `N` (first save is `1`). Stale revisions return a Conflict naming current revision and last writer; User and Bot saves both emit Authority Events.
- **Search**: `reads_group` governs Canvas search, so revoking `Read` hides the Canvas too. `group_search` returns a Canvas hit (revision, last writer, snippet) beside Message matches when all query words match.

## Address and route

The Space resolves explicit principal ids first, then unique handwritten User names (all Space Users in public Groups; members in private Groups). Structured `@all` names Group Bots only, and Replies fall back within the same Thread.

- **Validation and ordering**: User addresses produce Notification recipients only. Target Bots deduplicate in Bot-id order, and any target lacking a Bot Group Grant refuses the entire send before recording a Message or Run.
- **Handoff projection**: A Handoff is a Bot-authored Message carrying `handoff` (root Message, `hop <= 32`, repeatable Bot path, send command). `/api/bot/messages` acquires Group lock then source and target Bot gates in id order, rechecks Grants, and appends Message and target Run together.
- **Handoff tool**: `handoff_to_bot` uses the same boundary while `/api/bot/messages` stays compatible. Its `to` field resolves a Bot id or unique exact Group Bot name (stripping optional leading `@`), refusing unknown or ambiguous names with available names and ids.
- **Handoff suppression**: Once a Run records a Handoff in the current Thread, completion MUST suppress trailing reply text until a newer User steer arrives; a later Handoff restores suppression. The Space MUST persist this suppression in Run hot state across cold History eviction and restart.
- **Silent replies**: With `allow_silent: true` and no external side-effect Action, an empty reply, exact `NO_REPLY` (once or repeated), or `.` / `…` MUST end silently (`neha.run.finished`). Stray edge `NO_REPLY` tokens around prose MUST be stripped; `allow_silent: false` MUST NOT suppress replies via `NO_REPLY`.
- **Silence revocation**: A User steer addressing the Bot (`@Bot`, `@all`, or Reply) MUST revoke silence permission for the rest of the Run. The Space MUST persist this revocation in Run hot state.
- **Unaddressed routing and settlement**: Unaddressed new Threads target `new_threads` Bots unless a User is named; intra-Thread fallback follows explicit Bot, Reply to Bot, then sole participating Bot. One transaction writes `neha.message.added` plus target Run places or steers, returning a settled `MessageSendResult` bound to the sending Account for replay even after leaving.
- **Lock ordering**: Grant, subscription, and Group send commands acquire locks in one order: approval decisions, Group locks by id, Bot admit locks by id, Bot gates by id, then projection. After waiting, commands re-read Grants and route and append once.

## Runs and control

Each Bot keeps a serial queue, Threads isolate context and work state, and different Bots run in parallel. Target queues never stop existing Runs.

- **Steers and waits**: A steer targets only a working Run in the same Thread for the same Acting User; waiting Runs hold no execution place.
- **Stop, leave, and delete**: Only the Acting User (or Bot owner after losing Bot Access) stops an ordinary Run; Board Runs follow [Board](../../board/product.md#blocked-work). Leaving revokes only the caller's User Grant and stops their work; Owner deletion stops every Group Run before appending `neha.group.deleted` with former member ids and `was_public`.

## Visibility

Chats require `owned_chat` for reads, Files, and Search, and `reads_chat` (with Bot Access) for sending. Groups require effective `Read` (`reads_group`), making public Groups readable to every Space User.

- **Diagnostics boundary**: Run diagnostics (`run_show`, Action output, screenshots, Action images) remain Acting-User only across live streams and catch-up. Non-acting Group readers receive `neha.group.state_changed` (Group and Thread ids only) instead of Run lifecycle Events.
- **Tombstones and lifecycle visibility**: `neha.bot.deleted` reaches all signed-in Users while the projection records deleted-Bot name tombstones per Group. Newly authorized readers read full history via `conversation_read`; losing the last `Read` delivers only the revocation Event.
- **Deletion visibility**: `neha.group.deleted` reaches every signed-in User when `was_public` is true, else only former members named by the Event. Record rows and File bytes remain stored while `reads_group` blocks all reads and Search.

## Approval and Question projections

The Record holds complete Approvals and Questions; every Group reader receives the same Vault-free projection across `approval_list`, `question_list`, the attention projection, live frames, and catch-up.

Group `Allow` is once-only and writes no lasting Approval rule or first-use consent. Effective `Post` or `Manage` Users MAY answer Approvals and Questions; `Read` Users are refused.

## Model context

- **Role mapping**: Acting User Messages enter as instructions, the target Bot's own older Messages as assistant output, and other Users' or Bots' Messages as author-labeled user-role data blocks.
- **Thread isolation and compaction**: A Group Run replays only its Thread's Root and Replies with independent compaction per `(Thread, Bot)`. Requests inject Bot instructions, Group memory, skills, and File/Page instructions while excluding Chat history and `owner`/`user` Memory.
- **Live Group tools**: Snapshot tools read the start cursor, while `group_read` and `group_search` read the live cursor across readable Threads, rechecking Group Grants and recording answers as Record tool results. Neither adds an Event, table, or Command, and Chats offer neither.
- **Canvas tools**: `canvas_read` and `canvas_edit` are Group-bound Record operations (`canvas_edit` takes the Group lock and checks `expected_revision`; Subagents get `canvas_read` only). Static Group guidance names the tools without embedding Canvas text or revision so edits never bust the prompt prefix.
