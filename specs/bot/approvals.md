# Approvals

## Why

A Bot can run commands, change files, control desktop apps, and change Space resources. Trust holds only when risky actions pause for human judgment while routine work the owner already trusted flows freely.

## Why this way

- **Hosted frictionless, Local earned**: A Hosted Computer runs routine workspace Actions unasked; its container isolates them. A Local Computer runs natively after consent, and its policy decides what asks.
- **Three trust modes**: `Standard` gates by machine and tool boundaries, `Minimal prompts` skips routine confirmations where the owner's trust applies, and `Auto review` lets a review Model judge. None lowers a hard boundary or adds a card for external taint alone.
- **Trust tiers for Local and SSH**: `OwnerWatched` covers the owner's 1:1 Chat, attended Subagents and deliveries, and solo Board Tasks; `OwnerSchedule` covers owner Schedules without external taint. Shared containers and other unattended Runs stay `UnattendedExternal` or `Shared`.
- **Minimal prompts means minimal**: Under `OwnerWatched`, `Minimal prompts` skips routine confirmations, including a Local Computer's first use and Ask every actions. It also skips owner-Schedule work under a Local Allow policy and never skips a tainted Automation create or update.
- **User-wide plain-language exceptions**: A User MAY set own `Ask first` or `Never ask` rules; `Ask first` confirms matching Actions in every mode and outranks the User's request. `Never ask` only relaxes routine `Auto review`; neither crosses a hard boundary or an `Ask first` rule, and the payment confirmation stays on unless turned off.
- **Owner Schedules**: Under `Auto review` the reviewer reads the Schedule prompt; under `Minimal prompts` a Local Allow policy runs silently; otherwise a rule or narrowed card decides.
- **Home and granted Local share one policy**: A Computer Grant applies that per-machine policy in solo containers; a `transfer_file` follows its target's policy.
- **SSH has two policies**: An SSH Computer starts at `Ask every`, offers only `Ask every` or `Run directly`, and resets when its connection settings change. `Run directly` applies only to the owner's `OwnerWatched` or `OwnerSchedule` Runs in solo containers.
- **Two-level tainting over ad-hoc heuristics**: External reads taint a Run across restarts; its own Computer work taints it internally only. Hosted and Local Computers in one Space never taint each other.
- **Outside sources taint externally**: Space MCP, open-web reads, Library Pages, `externalRead` scripts, SSH Computers, Watcher/`ProcessEvent` wakes, and tainted Subagents set external taint. It serves `Auto review` and `Standard`'s protection of Automations and routine Space management, never a hard card on allowed Local work.
- **Primary Bot owns Space management**: Only the User's built-in Primary Bot holds Space management, which is never shared or switched. The Primary Bot MAY still join Groups and Boards; its Space management Approval is answered by the Acting User or owner.
- **Approval stays with the work**: In a Chat only the Acting User decides; a single-owner Group or standalone, unarchived Board follows that rule for its owner. Other Groups or Boards take one-time answers from a `Post` or `Manage` User; only the machine owner's first-use answer MAY set that machine's policy.
- **Review context is verified user words**: A review reads only the Acting User's text: the request, Steers, answered Questions, a solo Board Task's origin, and an owner Schedule's prompt. Confirmed words join the owner's for outside-only targets; the newest confirmations survive truncation.
- **An unavailable reviewer is named**: When `Auto review` has no usable review Model, the card reports review unavailable and falls back to human confirmation; reviewer failures keep their fail-closed policy.
- **Always allow matches whole commands**: An Allow shell prefix matches at a word boundary, refusing compound operators, substitutions, redirections, and non-read-only pipes. It accepts safe stderr redirects and read-only filter pipes; derivation refuses interpreters, wrappers, environment prefixes, leading options, and destructive heads.

## Principles

- **External taint guides Auto review, not hard Local friction**: Where the owner watches, a Home or granted Local Computer follows its per-machine policy whatever the Run read. Under `Auto review` a review Model checks a change after external taint, skipping reads and proven read-only shell pipelines, and asks only when unsure.
- **Computer MCP shares the machine's trust**: It runs only in the owner's solo containers, never shared ones; Hosted and Local answers are internal, while Space MCP and SSH are external. Explicit `Ask` rules, policy, and `Auto review` after external taint apply.
- **Per-machine policy governs Local execution**: Only a Local Computer's owner sets its Allow, Ask first, or Ask every policy. Ask first waits for the first-use answer; only `Minimal prompts` where the owner watches skips it.
- **High-risk boundaries never auto-skip**: SSH actions, Neha's configuration, explicit `Ask` rules, outgoing drafts, blind Vault fills, non-owner, shared, or unattended Local mutations, and privilege changes never auto-skip in any mode. Privilege changes and external-taint Review cards MUST NOT be bypassed by lasting `Allow` rules.
- **Local application control rides the machine's consent**: Once a Local Computer's owner consents, application observation and input follow that machine's policy like native execution, with `Auto review` after external taint. Explicit `Ask` rules, blind-fill confirmation for saved secrets, and non-owner or unattended refusal MUST still apply.
- **Conservative tie-breaking and fail-closed review**: Equal-priority `Ask` rules beat `Allow`, and ambiguous commands fail closed when an `Ask` rule exists. `Auto review` never reads untrusted tool outputs; a `Standard` card fails closed to humans, while an external-taint check falls back without a reviewer.
- **Outside-only targets guide Auto review**: For externally tainted state-changing or outgoing actions, the review request MAY list targets found in external content but not the owner's words. Only extracted strings, never outside content, are sent; the list is auxiliary, not proof.
- **Target matching is deliberately conservative**: Comparison folds case and whitespace without NFKC or public-suffix expansion over a bounded recent window. Variants MAY be missed; the reviewer decides, and no hard gate turns Allow into Ask.
- **Denied means denied**: A denied Action MUST NOT run or retry in the same Run; a waiting Approval MUST NOT stall other queued Runs.
- **Scoped, immutable decisions**: Computer `Allow` rules bind one Computer; MCP `Allow` rules bind one `(server, tool)`, and MCP tools never alias built-in tools. A single-owner Group or standalone, unarchived Board MAY hold lasting rules; a shared container keeps one-time answers, except the machine owner's first-use answer.

## Gaps

- Canceling an open Approval without stopping its Run is not yet available.
- Default Approval gates for cross-owner Bot connections are not yet specified.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
