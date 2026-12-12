# Subagents

[product.md](product.md) states observable behavior. This page states child lanes, delivery projection, taint propagation, and capability boundaries.

## Authority

Owned by bot. Depends on [Space](../../space/design.md#events), [Bot](../design.md), [Approvals](../approvals/design.md#auto-review-and-tainting), and [Board](../../board/design.md).

## Laws

1. Each Subagent runs in its own queue lane isolated from the Bot's main lane, Roster status, and Plan. Board scheduling binds `active_run` on the main lane while holding Task settlement until every child completes and delivers.
2. Child Run IDs MUST derive deterministically from `(parent Run, Step, call)` and commit with `neha.subagent.answered` so replay never spawns duplicates.
3. A Subagent's Run token MUST admit Conversation File reads while refusing Message, File, and Page creation (`403`).
4. Delivery state is projected from unread finished child Runs and consumed via `neha.run.reply.consumed_deliveries` without a separate delivery Event.
5. Every finished child Run MUST persist its durable `tainted` boolean before Hot eviction so parent delivery and detail reads preserve taint across restarts.

## Lanes, delivery, and capabilities

- **Lanes & delivery**: Follow-up turns queue on the child's lane reconstructing private `(input, result)` history without a parallel table, suppressing Notifications until parent reply. Idle Chats/Groups queue one coalesced delivery Run while Board Task Subagents resume `active_run`; reading any non-`false` durable `tainted` bit taints the parent live and on replay.
- **Capabilities & limits**: Subagents MAY use Workspace, process, Skill, MCP, Plan, and read-only context tools; Conversation/durable mutations and nested spawns MUST be withheld and refused. Space `[limits]` applies the stricter of global and Subagent bounds, accepting `max_subagent_depth` only as `1`.
