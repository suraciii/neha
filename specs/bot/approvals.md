# Approvals

## Why

A Bot can run commands, touch host folders, control desktop apps, and change Space resources. Trust holds only when risky actions pause for human judgment while routine sandbox work flows freely.

## Why this way

- **Hosted frictionless, Local earned**: Isolated Hosted Computers run routine workspace Actions unasked so Chat feels effortless. Local Computers ask on first use and require explicit owner Grants outside the Workspace.
- **Three trust modes**: `Standard` keeps conservative gates, while `Minimal prompts` cuts routine friction in attended Chats without lowering high-risk boundaries. `Auto review` delegates eligible checks to a review Model and fails closed to humans when uncertain.
- **Unified tainting over ad-hoc heuristics**: Reading untrusted external content (shell, files, MCP, Screen, Watchers, or tainted Subagents) taints the Run across restarts. Taint blocks silent Automations, Space changes, and cross-Computer pivots.
- **Approval stays with the work**: In a Chat, only the Acting User decides. In a Group or Board, any User with `Post` or `Manage` can answer once without creating lasting rules.

## Principles

- **High-risk boundaries never auto-skip**: SSH actions, tainted cross-Computer pivots, file transfers, app control, host folder Grants, and privilege Space changes never auto-skip under `Minimal prompts` or `Auto review`. Tainted pivots, transfers, folder Grants, and privilege Space changes MUST NOT bypass human approval via lasting `Allow` rules.
- **Conservative tie-breaking and fail-closed review**: Equal-priority `Ask` rules beat `Allow`, and ambiguous commands fail closed when an `Ask` rule exists. `Auto review` never reads untrusted tool outputs and falls back to humans whenever unavailable or uncertain.
- **Denied means denied**: A denied Action MUST NOT run or retry in the same Run, and a waiting Approval MUST NOT stall other queued Runs.
- **Scoped, immutable decisions**: Computer `Allow` rules bind one Computer, MCP `Allow` rules bind one `(server, tool)`, and neither forms in Groups or Boards. Decisions bind immutably to their waiting Action, and MCP tools never alias built-in tools.

## Gaps

- Canceling an open Approval without stopping its Run is not yet available.
- Default Approval gates for payments, saved credential autofill, and cross-owner Bot connections are not yet specified.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
