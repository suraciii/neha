# Approvals

## Why

A Bot can run commands, change files, control desktop apps, and change Space resources. Trust holds only when risky actions pause for human judgment while routine work the owner already trusted flows freely.

## Why this way

- **Hosted frictionless, Local earned**: A Hosted Computer runs routine workspace Actions unasked because its container isolates them. A Local Computer runs natively only after its owner consents, and its per-machine policy decides what asks there.
- **Three trust modes**: `Standard` gates by machine and tool boundaries, `Minimal prompts` skips routine confirmations where the owner watches, and `Auto review` lets a review Model judge. None of them lowers a hard boundary, and no mode adds a card to allowed Local work for external taint alone.
- **Minimal prompts means minimal**: Where the owner watches, meaning their attended Chats and single-owner private Groups or standalone, unarchived Boards, `Minimal prompts` skips routine confirmations. That covers a paired Local Computer's first use and routine Ask every actions, a Space MCP server's first write, and routine Automation and management writes.
- **Home and granted Local share one policy**: A Computer Grant already limits a granted Local Computer to its owner's own attended Chat. It follows the same per-machine policy as a Home Local Computer, and a `transfer_file` follows its target machine's policy.
- **Two-level tainting over ad-hoc heuristics**: External reads taint a Run externally across restarts; its own commands, files, screen, and Hosted or Local Computer MCP answers taint it internally only. The owner's own Hosted and Local Computers in one Space never taint each other's actions.
- **Outside sources taint externally**: Space MCP, an open-web browser, a Library Page, an `externalRead` script, an SSH Computer, a Watcher or `ProcessEvent` wake, or a tainted Subagent sets external taint. External taint serves `Auto review` and `Standard`'s protection of Automations and routine Space management, never a hard card on allowed Local work.
- **Primary Bot owns Space management**: The capability belongs only to the User's built-in Primary Bot, which is never shared or switched; sharing a Bot never shares that capability. The Primary Bot MAY still join Groups and Boards, and a Space management Approval is still answered by the Acting User or the Bot's owner.
- **Approval stays with the work**: In a Chat, only the Acting User decides; a single-owner private Group or standalone, unarchived Board follows that same rule for its owner. Any other Group or Board takes one-time answers from a `Post` or `Manage` User, where only the machine owner's first-use answer MAY still set that machine's policy.

## Principles

- **External taint guides Auto review, not hard Local friction**: Where the owner watches, a Home or granted Local Computer follows its per-machine policy whatever the Run read. Under `Auto review` a review Model checks a change that follows external taint, skipping reads and proven read-only shell pipelines, and asks the owner only when it is unsure.
- **Computer MCP shares the machine's trust**: It runs only in the owner's private conversation, never a shared container. A Hosted or Local Computer's answer is internal, Space MCP and an SSH Computer's external; explicit `Ask`/`Deny` rules, the per-machine policy, and `Auto review` after external taint apply.
- **Per-machine policy governs Local execution**: Only a Local Computer's owner sets its policy: Allow, Ask first, or Ask every. Ask first waits for the owner's first-use answer, a non-owner in a shared Group or Board never runs silently, and only `Minimal prompts` where the owner watches skips it.
- **High-risk boundaries never auto-skip**: SSH actions, Neha's configuration, explicit `Ask` rules, outgoing drafts, blind Vault fills, non-owner, shared, or unattended Local mutations, and privilege changes never auto-skip in any mode. Privilege changes and external-taint Review cards MUST NOT be bypassed through a lasting `Allow` rule.
- **Local application control rides the machine's consent**: Once a Local Computer's owner consents, application observation and input follow that machine's policy like native execution, with `Auto review` after external taint. Explicit `Ask` or `Deny` rules, blind-fill confirmation for saved secrets, and non-owner or unattended refusal MUST still apply.
- **Conservative tie-breaking and fail-closed review**: Equal-priority `Ask` rules beat `Allow`, and ambiguous commands fail closed when an `Ask` rule exists. `Auto review` never reads untrusted tool outputs; a card `Standard` would raise fails closed to humans, while an external-taint check falls back to `Standard` when the reviewer is unavailable.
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
