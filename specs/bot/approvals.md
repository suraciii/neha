# Approvals

## Why

A Bot can run commands, change files, control desktop apps, and change Space resources. Trust holds only when risky actions pause for human judgment while routine work the owner already trusted flows freely.

## Why this way

- **Hosted frictionless, Local earned**: A Hosted Computer runs routine workspace Actions unasked because its container isolates them. A Local Computer runs natively only after its owner consents, and its per-machine policy decides what asks there.
- **Three trust modes**: `Standard` keeps conservative gates; `Minimal prompts` cuts routine friction for the owner in attended Chats and single-owner private Groups or standalone, unarchived Boards. `Auto review` delegates eligible checks to a review Model and fails closed to humans when uncertain, without lowering high-risk boundaries.
- **Two-level tainting over ad-hoc heuristics**: External reads taint a Run externally across restarts; its own commands, files, screen, and Home Computer MCP answers taint it internally only. External taint gates Local mutations and cross-Computer pivots; aggregate taint gates Space writes (`remember`/`forget`, Automations, Space management, Space MCP, Subagent inheritance).
- **Primary Bot owns Space management**: The capability belongs to the User's Primary Bot alone, never to a per-Bot switch or a shared Bot. A Space management Approval is still answered by the Acting User or the Bot's owner.
- **Approval stays with the work**: In a Chat, only the Acting User decides; a single-owner private Group or standalone, unarchived Board follows that same rule for its owner. Any other Group or Board takes one-time answers from a `Post` or `Manage` User, where only the machine owner's first-use answer MAY still set that machine's policy.

## Principles

- **A Local mutation after external taint asks**: After external content taints a Run, a Local command or write that changes the machine MUST pass an Approval. Reads and proven read-only shell pipelines stay clean, and Auto review judges the mutation when a review model resolves.
- **Computer MCP shares the machine's trust**: Computer MCP runs only in the owner's private conversation, never a shared container, and its Home Computer answer is internal; Space MCP is external. Explicit `Ask`/`Deny` rules, the Local external-taint gate, Hosted isolation, and auto review still apply.
- **Per-machine policy governs Local execution**: Only a Local Computer's owner sets its policy: Allow, Ask first, or Ask every. A non-owner in a shared Group or Board never runs commands there silently.
- **High-risk boundaries never auto-skip**: SSH actions, tainted cross-Computer pivots, file transfers, a Local Computer's first use, and privilege Space changes never auto-skip under `Minimal prompts` or `Auto review`. The external-taint boundary and privilege changes MUST NOT bypass human approval through a lasting `Allow` rule.
- **Local application control rides the machine's consent**: Once a Local Computer's owner consents, application observation and input follow that machine's policy and taint boundary like native execution. Explicit `Ask` or `Deny` rules, blind-fill confirmation for saved secrets, and non-owner or unattended refusal MUST still apply.
- **Conservative tie-breaking and fail-closed review**: Equal-priority `Ask` rules beat `Allow`, and ambiguous commands fail closed when an `Ask` rule exists. `Auto review` never reads untrusted tool outputs and falls back to humans whenever unavailable or uncertain.
- **Outside-only targets guide Auto review**: For externally tainted state-changing or outgoing actions, the review request MAY list targets found in external content but not the owner's words. Only extracted strings are sent — never the outside content — and the list is an auxiliary strong signal, not a semantic proof.
- **Target matching is deliberately conservative**: Comparison folds case and whitespace without NFKC or public-suffix expansion over a bounded recent window of finished external outputs, so variants MAY be missed. The reviewer decides, and no hard gate turns Allow into Ask by default.
- **Denied means denied**: A denied Action MUST NOT run or retry in the same Run, and a waiting Approval MUST NOT stall other queued Runs.
- **Scoped, immutable decisions**: Computer `Allow` rules bind one Computer, MCP `Allow` rules bind one `(server, tool)`, and MCP tools never alias built-in tools. A single-owner private Group or standalone, unarchived Board MAY hold lasting rules for its owner, while a shared container keeps one-time answers except the machine owner's first-use policy answer.

## Gaps

- Canceling an open Approval without stopping its Run is not yet available.
- Default Approval gates for payments and cross-owner Bot connections are not yet specified.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
