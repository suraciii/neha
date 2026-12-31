# Approvals

## Why

A Bot can run commands, change files, control desktop apps, and change Space resources. Trust holds only when risky actions pause for human judgment while routine work the owner already trusted flows freely.

## Why this way

- **Hosted frictionless, Local earned**: A Hosted Computer runs routine Actions unasked; the container isolates them. A Local Computer runs natively after consent; its policy decides what asks.
- **Three trust modes**: `Standard` gates by machine and tool boundaries, `Minimal prompts` skips routine confirmations under the owner's trust, and `Auto review` lets a reviewer judge. None lowers a hard boundary or adds a card for taint alone.
- **Trust tiers for Local and SSH**: `OwnerWatched` covers owner 1:1 Chats, attended Subagents, solo Board Tasks, and solo-container Hosted/Local `ProcessEvent` wakes (non-Watcher, non-Schedule); `OwnerSchedule` covers verified Schedules/wakes. Shared, SSH, and Watcher Runs stay `UnattendedExternal`/`Shared`.
- **Minimal prompts means minimal**: `Minimal prompts` skips routine confirmations for `OwnerWatched` work and clean Local `OwnerSchedule`, including first use and `Ask every time` actions. SSH, an externally tainted Schedule, Space MCP, management, high-risk boundaries, and an unseen app still ask; a tainted Automation create or update never skips.
- **User-wide plain-language exceptions**: A User MAY set `Ask first` or `Never ask` rules; `Ask first` confirms matching Actions in every mode and outranks requests. `Never ask` only relaxes routine `Auto review`; neither crosses a hard boundary or an `Ask first` rule, and payment confirmation stays on unless disabled.
- **Owner Schedules**: A Local clean `OwnerSchedule` runs silently under `Run directly`, a consented `Ask once` Bot, or `Minimal prompts`; otherwise a rule or narrowed card decides. External taint downgrades it to `UnattendedExternal`; `Auto review` reviews it.
- **Home and granted Local share one policy**: A Computer Grant applies that policy in solo containers; a `transfer_file` follows its target's policy.
- **SSH has two policies**: An SSH Computer starts at `Ask every time`, offers only that or `Run directly`, and resets on a settings change. `Run directly` covers only owner `OwnerWatched` or `OwnerSchedule` Runs in solo containers.
- **Two-level tainting over ad-hoc heuristics**: External reads taint a Run across restarts; own Hosted/Local work, including solo `ProcessEvent` wakes, taints only internally. Hosted and Local Computers never taint each other; external taint stays single-Run across wakes.
- **Outside sources taint externally**: Space MCP, open web, Library Pages, `externalRead` scripts, SSH, Watchers, and tainted Subagents taint the Run externally. It guides `Auto review` and protects Automations and routine Space management there, never a hard Local card for owner work.
- **Primary Bot owns Space management**: Only the built-in Primary Bot holds Space management, never shared or switched. It MAY still join Groups and Boards; its management Approval is answered by the Acting User or owner.
- **Approval stays with the work**: In a Chat only the Acting User decides; a single-owner Group or standalone, unarchived Board follows it. Other Groups or Boards take one-time answers from a `Post`/`Manage` User; only the machine owner's first-use or update answer MAY set policy, never a rule.
- **Review context is verified user words**: Reviews read only Acting User text (request, Steers, answers, Task origin, Schedule prompt), never terminal output, grounding outside-only targets. Owner solo Space-owned non-Watcher `ProcessEvent` wakes MAY add fenced process metadata.
- **An unavailable reviewer is named**: When `Auto review` has no usable review Model, the card reports review unavailable and falls back to a human; reviewer failures fail closed.
- **Always allow matches whole commands**: An Allow shell prefix matches at word boundaries, refusing compound operators, substitutions, redirections, and non-read-only pipes. It accepts safe stderr redirects and read-only filters; derivation refuses interpreters, wrappers, env prefixes, leading options, and destructive heads.

## Principles

- **External taint guides Auto review, not hard Local friction**: Where the owner watches, a Home or granted Local Computer follows its policy whatever was read. Under `Auto review` a review Model checks changes after taint, skipping reads, proven read-only pipelines, and declared-read-only Skill scripts.
- **Computer MCP shares the machine's trust**: It runs only in owner solo containers; Hosted and Local answers are internal, while Space MCP and SSH are external. Explicit `Ask` rules, policy, and `Auto review` after external taint apply.
- **Per-machine policy governs Local execution and updates**: Only a Local Computer's owner sets its `Run directly`, `Ask once`, or `Ask every time` policy and automatic-update choice. `Ask once` waits for the first-use answer; once answered, that Bot runs watched work and clean schedules directly, and `Minimal prompts` skips first use there.
- **High-risk boundaries never auto-skip**: SSH actions, Neha configuration, explicit `Ask` rules, outgoing drafts, blind Vault fills, non-owner, shared, or unattended Local mutations, and privilege changes never skip. External-taint Review cards, privilege changes, and every Computer update MUST NOT be bypassed by lasting `Allow` rules or app grants.
- **Local application control is granted per app**: One owner answer covers an app's observation, operation, and waiting first-use question; `activate` needs separate consent; `show` stays silent. Machine policy, `Auto review` after taint, explicit `Ask` rules, blind-fill confirmation, and non-owner or unattended refusal MUST still apply.
- **Conservative tie-breaking and fail-closed review**: Equal-priority `Ask` rules beat `Allow`, and ambiguous commands fail closed under an `Ask` rule. `Auto review` never reads untrusted tool outputs; a `Standard` card fails closed to humans, and external-taint checks fall back without one.
- **Outside-only targets guide Auto review**: For tainted state-changing or outgoing actions, the review request MAY list targets found in external content but not owner words. Only extracted strings, never outside content, are sent; it is auxiliary.
- **Target matching is deliberately conservative**: Comparison folds case and whitespace, not NFKC or public suffix, over a bounded recent window. Variants MAY be missed; the reviewer decides.
- **Denied means denied**: A denied Action MUST NOT run or retry in the same Run; a waiting Approval MUST NOT stall other queued Runs.
- **Scoped, immutable decisions**: Computer `Allow` rules bind one Computer; MCP `Allow` rules bind one `(server, tool)`; MCP tools never alias built-in tools. A single-owner Group or unarchived standalone Board MAY hold lasting rules; a shared container keeps one-time answers, except the owner's first-use answer or machine-level app grant.

## Gaps

- Canceling an open Approval without stopping its Run is not yet available.
- Default Approval gates for cross-owner Bot connections are not yet specified.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
