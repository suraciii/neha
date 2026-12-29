# Approvals

## Why

A Bot can run commands, change files, control desktop apps, and change Space resources. Trust holds only when risky actions pause for human judgment while routine work the owner already trusted flows freely.

## Why this way

- **Hosted frictionless, Local earned**: A Hosted Computer runs routine Actions unasked; its container isolates them. A Local Computer runs natively after consent, and its policy decides what asks.
- **Three trust modes**: `Standard` gates by machine and tool boundaries, `Minimal prompts` skips routine confirmations under the owner's trust, and `Auto review` lets a reviewer judge. None lowers a hard boundary or adds a card for external taint alone.
- **Trust tiers for Local and SSH**: `OwnerWatched` covers the owner's 1:1 Chat, attended Subagents, solo Board Tasks, and solo-container Hosted/Local `ProcessEvent` wakes (non-Watcher, non-Schedule); `OwnerSchedule` covers verified Schedules/wakes. Shared, SSH, and Watcher Runs stay `UnattendedExternal`/`Shared`.
- **Minimal prompts means minimal**: Under `OwnerWatched`, `Minimal prompts` skips routine confirmations, including a Local Computer's first use and `Ask every time` actions. It also skips owner-Schedule work under a Local `Run directly` policy and never skips a tainted Automation create or update.
- **User-wide plain-language exceptions**: A User MAY set `Ask first` or `Never ask` rules; `Ask first` confirms matching Actions in every mode and outranks the request. `Never ask` only relaxes routine `Auto review`; neither crosses a hard boundary or an `Ask first` rule, and payment confirmation stays on unless turned off.
- **Owner Schedules**: Under `Auto review` the reviewer reads the Schedule prompt; under `Minimal prompts` a Local `Run directly` policy runs silently; otherwise a rule or narrowed card decides.
- **Home and granted Local share one policy**: A Computer Grant applies that policy in solo containers; a `transfer_file` follows its target's policy.
- **SSH has two policies**: An SSH Computer starts at `Ask every time`, offers only that or `Run directly`, and resets when its connection settings change. `Run directly` applies only to the owner's `OwnerWatched` or `OwnerSchedule` Runs in solo containers.
- **Two-level tainting over ad-hoc heuristics**: External reads taint a Run across restarts; own Hosted/Local work, including solo `ProcessEvent` wakes, taints internally only. Hosted and Local Computers never taint each other, and external taint stays single-Run across wakes.
- **Outside sources taint externally**: Space MCP, open web, Library Pages, `externalRead` scripts, SSH, Watchers, and tainted Subagents set external taint for that Run. It guides `Auto review` and protects Automations and routine Space management in that Run, never a hard Local card for the owner's work.
- **Primary Bot owns Space management**: Only the User's built-in Primary Bot holds Space management, never shared or switched. It MAY still join Groups and Boards; its Space management Approval is answered by the Acting User or owner.
- **Approval stays with the work**: In a Chat only the Acting User decides; a single-owner Group or standalone, unarchived Board follows it for its owner. Other Groups or Boards take one-time answers from a `Post` or `Manage` User; only the machine owner's first-use or update answer MAY set its policy, never a rule.
- **Review context is verified user words**: Reviews read only the Acting User's text (request, Steers, answers, Task origin, Schedule prompt), never terminal output, grounding outside-only targets. Owner solo Space-owned non-Watcher `ProcessEvent` wakes MAY add fenced process metadata as context only.
- **An unavailable reviewer is named**: When `Auto review` has no usable review Model, the card reports review unavailable and falls back to a human; reviewer failures fail closed.
- **Always allow matches whole commands**: An Allow shell prefix matches at a word boundary, refusing compound operators, substitutions, redirections, and non-read-only pipes. It accepts safe stderr redirects and read-only filter pipes; derivation refuses interpreters, wrappers, env prefixes, leading options, and destructive heads.

## Principles

- **External taint guides Auto review, not hard Local friction**: Where the owner watches, a Home or granted Local Computer follows its policy whatever the Run read. Under `Auto review` a review Model checks a change after external taint, skipping reads, proven read-only shell pipelines, and declared-read-only Skill scripts.
- **Computer MCP shares the machine's trust**: It runs only in the owner's solo containers; Hosted and Local answers are internal, while Space MCP and SSH are external. Explicit `Ask` rules, policy, and `Auto review` after external taint apply.
- **Per-machine policy governs Local execution and updates**: Only a Local Computer's owner sets its `Run directly`, `Ask once`, or `Ask every time` policy and its automatic-update choice. `Ask once` waits for the first-use answer; only `Minimal prompts` where the owner watches skips it.
- **High-risk boundaries never auto-skip**: SSH actions, Neha's configuration, explicit `Ask` rules, outgoing drafts, blind Vault fills, non-owner, shared, or unattended Local mutations, and privilege changes never auto-skip in any mode. Privilege changes, external-taint Review cards, and every Computer update MUST NOT be bypassed by lasting `Allow` rules.
- **Local application control rides the machine's consent**: Once a Local Computer's owner consents, application observation and input follow its policy like native execution, with `Auto review` after external taint. Explicit `Ask` rules, blind-fill confirmation for saved secrets, and non-owner or unattended refusal MUST still apply.
- **Conservative tie-breaking and fail-closed review**: Equal-priority `Ask` rules beat `Allow`, and ambiguous commands fail closed when an `Ask` rule exists. `Auto review` never reads untrusted tool outputs; a `Standard` card fails closed to humans, and an external-taint check falls back without a reviewer.
- **Outside-only targets guide Auto review**: For externally tainted state-changing or outgoing actions, the review request MAY list targets found in external content but not the owner's words. Only extracted strings, never outside content, are sent; the list is auxiliary, not proof.
- **Target matching is deliberately conservative**: Comparison folds case and whitespace, not NFKC or public suffix, over a bounded recent window. Variants MAY be missed; the reviewer decides.
- **Denied means denied**: A denied Action MUST NOT run or retry in the same Run; a waiting Approval MUST NOT stall other queued Runs.
- **Scoped, immutable decisions**: Computer `Allow` rules bind one Computer; MCP `Allow` rules bind one `(server, tool)`, and MCP tools never alias built-in tools. A single-owner Group or standalone, unarchived Board MAY hold lasting rules; a shared container keeps one-time answers, except the owner's first-use answer.

## Gaps

- Canceling an open Approval without stopping its Run is not yet available.
- Default Approval gates for cross-owner Bot connections are not yet specified.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
