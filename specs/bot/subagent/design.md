# Subagents

[product.md](product.md) states observable Subagent behavior. This page states child Run Events, queue lanes, delivery projection, taint propagation, and capability boundaries.

## Authority

Owned by bot. Depends on [Space](../../space/design.md#events) for Run and Subagent Events, [Bot](../design.md) for the built-in loop and Run token, [Approvals](../approvals/design.md#auto-review-and-tainting) for taint propagation, and [Board](../../board/design.md) for Task settlement.

## Laws

1. Each Subagent runs in its own queue lane isolated from the Bot's main lane, Roster status, and Plan. Board scheduling binds `active_run` on the main lane while holding Task settlement until every child completes and delivers.
2. Child Run IDs MUST derive deterministically from `(parent Run, Step, call)` and commit with `neha.subagent.answered` so replay never spawns duplicates.
3. A Subagent's Run token MUST admit reading Conversation Files (`GET /api/bot/files/{id}`) while refusing Message, File, and Page creation (`403`).
4. Delivery state is projected from unread finished child Runs and consumed via `neha.run.reply.consumed_deliveries` without a separate delivery Event.
5. Every finished child Run MUST persist its durable `tainted` boolean before Hot eviction so parent delivery and detail reads preserve taint across restarts.

## Events and lanes

- **Run Events**: `neha.run.queued` (`origin: subagent`) carries `subagent`, `subagent_title`, `subagent_parent`, delegated `input`, and parent Conversation, anchor Message, Bot, and Acting User (`neha.run.started` repeats `subagent`). No separate creation Event or parallel history table exists.
- **Follow-up turns**: `subagent_send` queues another `neha.run.queued` on that Subagent's lane. Prompt building reconstructs private history from prior `(input, result)` pairs plus a parent-reporting instruction.
- **Answers & lane isolation**: `neha.subagent.answered` is an Authority Event (unknown readers MUST stop) recording exact parent tool answers, lists, and refusals. Child writes serialize under the Bot's gate on their own lane so Chat/Group Stop skips them (Board stop/cancel ends child lanes), suppressing Notifications until parent reply.

## Delivery and capability boundary

- **Delivery & taint**: Child replies stay in `neha.run.reply` without posting a Message; reading a delivery whose durable `tainted` bit is not `false` taints the parent Run live and on replay. When idle in a Chat or Group, Space queues at most one coalesced `subagent_delivery` Run; finished Board Task Subagents resume the Task's bound `active_run` in the same Task binding.

| Capability class | Parent Run (Chat, Group, or Board Task) | Subagent Run |
| --- | --- | --- |
| Subagent control | `subagent_spawn`, `subagent_send`, `subagent_list`, `subagent_stop` | Denied (depth fixed at 1) |
| Workspace and read-only context | Full | Shell, file, `process_*`, Skills and `run_skill_script`, MCP loader and tools, `plan`, and memory, history, credential, Group, Board, and Canvas reads |
| Conversation and durable mutations | Full | Denied: `ask_user`, `handoff_to_bot`, `request_takeover`, screen and app tools, `remember`, `forget`, `request_credential`, `delete_credential`, `automation_*`, `canvas_edit`, `space_*`, and HTTP Message, File, or Page writes |

Space `[limits]` bounds concurrent Subagents, deliveries, wall-clock duration, and Actions (taking the stricter of global and Subagent limits), accepting `max_subagent_depth` only as `1`.
