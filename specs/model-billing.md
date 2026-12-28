# Model and Billing

## Why

A solo User wants to paste an API key and start chatting immediately. Teams need shared Space keys with per-Member limits, while Hosted Operators fund managed Models, hosted web search, and Hosted Computers through one currency-free Account Credit balance.

Separating who supplies a resource from who consumes it keeps Personal keys private, Space spend bounded, and Operator keys strictly on the Control Plane.

## Why this way

- **Three Provider scopes match who pays**: `Personal` Providers stay private to one User, while `Space` Providers share an Admin-supplied key across the Space. `Deployment` Providers supply Operator-managed Models from the Control Plane without exposing keys to Spaces.
- **One paste to connect**: A built-in Catalog supplies defaults for major vendors so connecting takes one key, while custom OpenAI-compatible and Anthropic endpoints support live model discovery and explicit overrides.
- **One currency-free Account Credit balance**: Multi-Space Deployment Models, hosted web search, and Hosted Compute debit whole-number Account Credits while fiat pricing stays in external purchase flows. Space Member limits govern Space Providers (and single-Space Hosted Compute) in estimated USD without mixing units.
- **Operator-scaled Catalog pricing**: Credits use a fine-grained integer scale rather than 1:1 with a major fiat unit. Operators map USD Catalog prices into Credits (such as `720` for roughly `¥1 = 100` Credits) without altering past ledgers.
- **Free is an explicit price**: Publishing a zero rate as Free lets Local and Hosted Deployments share one Computer and Model architecture without special-casing free tiers.

## Principles

- **Cost follows the Acting User for Models, and the owner for Compute**: Runs, Subagents, Automations, Board Tasks, and compaction bill Model spend to the Acting User. Hosted Compute bills the Computer's owner so shared-Bot machine costs stay predictable.
- **Immutable ledger history**: Recorded charges snapshot their rate and stay stable across later price edits, Bot deletions, and Member departures.
- **Refuse before waking**: Credit and quota admission run before starting a Hosted Worker or upstream Model call; draining stops compute cleanly while preserving the working directory's files.
- **Keys and Personal Models stay strictly isolated**: Deployment keys live strictly on the Control Plane. Personal Providers stay private, run only in the owner's solo containers, and are refused at a shared container's Run boundary while the Bot's 1:1 Chat keeps working.

## Gaps

- Signing in with a vendor subscription plan instead of an API key is not yet specified.

## User stories

- [S1 · Tell the Bot, and it gets done](USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S2 · Runs on its own schedule](USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S4 · A Bot on every machine I own](USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
