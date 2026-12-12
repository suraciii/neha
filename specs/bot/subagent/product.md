# Subagents

## Authority

Owned by bot; [design.md](design.md) states lane and Event boundaries. Depends on [Space](../../space/product.md#runaway-controls), [Approvals](../approvals/product.md#expiry-and-cancellation), and [Board](../../board/product.md#blocked-work).

## Laws

1. A Subagent acts under the parent Bot and Acting User's authority and MUST NOT post directly to the Conversation.
2. A Subagent MUST NOT spawn another Subagent.
3. A Board Task whose active Run spawned Subagents MUST stay `claimed` until every child finishes and delivers to the parent Run.
4. Stop on a Chat or Group stops the main Run only (the parent Bot stops individual Subagents); stopping or canceling a Board Task MUST stop its active Subagents.

## Behavior and bounds

- **Isolation & capabilities**: Starts with only the delegated request (no identity, Chat, Memory, or roster entry); follow-ups queue behind active child Runs reading only own prior turns. Reads Conversation history/Files under parent bounds and writes Workspace files, but MUST NOT post Messages/Files/Pages, hand off, ask Questions, use screen/app/Control tools, write Memory/Automations, or manage Bots.
- **Delivery & expiry**: Finished children return silently and coalesce to wake the parent once. Chat/Group Subagents use unattended expiry ([Approvals](../approvals/product.md#expiry-and-cancellation)); Board Task Subagents never expire unattended.

| Bound | Default | Overflow |
| --- | --- | --- |
| Concurrent Subagents per Bot | 4 | Spawns queue |
| Nesting depth | 1 | Refused |
| Per-Run limits | 30 minutes / 100 Actions (or stricter global) | Stops before next Action |
| Auto-deliveries | 8 between User Messages (or per Task Run) | Waits for User Message |
