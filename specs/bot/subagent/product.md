# Subagents

A Bot MAY delegate concurrent background work to a Subagent inside a Chat, Group Thread, or Board Task Thread while keeping the parent Conversation responsive. This page states Subagent authority, delivery, and limits; [design.md](design.md) states lane and Event boundaries.

## Authority

Owned by bot. Depends on [Space](../../space/product.md#runaway-controls) for Subagent concurrency and Run limits, [Approvals](../approvals/product.md#expiry-and-cancellation) for unattended expiry, and [Board](../../board/product.md#blocked-work) for Board Task Subagent settlement.

## Laws

1. A Subagent acts under the parent Bot and Acting User's authority and MUST NOT post directly to the Conversation.
2. A Subagent MUST NOT spawn another Subagent.
3. A Board Task whose active Run spawned Subagents MUST stay `claimed` until every child finishes and delivers to the parent Run.
4. Stop on a Chat or Group stops the main Run only (the parent Bot stops individual Subagents); stopping or canceling a Board Task MUST stop its active Subagents.

## Behavior and bounds

- **Isolation**: Starts in an isolated context with only the delegated request; no identity, Chat, Memory, roster entry, or direct User messages.
- **Follow-ups**: Parent Bots MAY continue a Subagent via `subagent_send`, queuing behind any active child Run. Subagents read only their own prior inputs and answers across turns.
- **Capabilities**: Reads Conversation history and Files under parent boundaries and writes deliverables to the shared Workspace, naming paths in its answer. MUST NOT post Messages, Files, or Pages, hand off, ask Questions, request Screen control, use screen or app tools, write Memory or Automations, or manage Bots.
- **Delivery & expiry**: Finished Subagents return silently and wake the parent once (coalescing multiple finished children before the next parent turn). Chat and Group Subagent Runs are [Unattended Runs](../../../CONTEXT.md) using unattended Approval expiry; Board Task Subagents follow the Board Task's no-unattended-expiry rule.

| Bound | Default | Overflow behavior |
| --- | --- | --- |
| Concurrent Subagents per Bot | 4 | Additional spawns wait in queue |
| Nesting depth | 1 | Nested spawn refused |
| Per-Run limits | 30 minutes / 100 Actions (or stricter global limit) | Run stops before next Action |
| Auto-deliveries | 8 between User Messages (or per Task Run until User Message resets) | Later finished Subagents wait for next User Message |
