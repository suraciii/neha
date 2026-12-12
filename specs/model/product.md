# Model

## Authority

Owned by model. [Space](../space/product.md) holds Space and Personal Providers, [Bot](../bot/product.md) chooses a Model, and [Billing](../billing/product.md) settles Usage and charges.

## Laws

1. A Space MUST have at least one usable Space Provider or funded Deployment Model before a Bot inheriting the Space default can work.
2. A Bot uses exactly one Model at a time.
3. A Model's capabilities are known before a Bot receives work.
4. A Personal Provider's Models MUST run only on private Bots when the Acting User owns that Provider.
5. A Deployment Provider's API key MUST remain on the Control Plane and MUST NOT enter any Space database or backup.

## Provider scopes

| Scope | Owner | Permitted users | Quota enforcement |
| --- | --- | --- | --- |
| Personal | One Space User | That User alone, on private Bots | None |
| Space | Space Owner or Admin | Every Space Member | [Space Member quota](../billing/product.md#credits-and-quotas) |
| Deployment | Operator on Control Plane | Spaces with positive [Deployment credit](../billing/product.md#credits-and-quotas) | [Deployment credit](../billing/product.md#credits-and-quotas) and [Space Member quota](../billing/product.md#credits-and-quotas) |

- **Disabling Personal Providers**: A Space Admin MAY disable Personal Providers in Space Settings. While disabled, adding, editing, refreshing, and preflighting fail; owners MAY still remove them.
- **Departure cleanup**: A Personal Provider belongs to one Space and deletes when its owner leaves or is removed. Historical usage ledger rows remain intact.
- **Private Bot restriction**: Only a private Bot (`owner_only`, in no Group, on no shared Board) MAY use a Personal Model; solo Boards are allowed. Sharing the Bot, adding it to a Group or shared Board, or sharing its solo Board MUST be refused until switched.

## Providers and discovery

Admins connect Space Providers, Users connect Personal Providers when allowed, and Operators connect Deployment Providers via Catalog, Custom-Discover, or Custom-Named modes.

- **Connect modes**: Catalog enriches `/models` with vendor Catalog data (falling back offline or when listing is unsupported). Custom-Discover queries `/models`; Custom-Named registers named Models directly.
- **Subset selection**: Discovery MAY pass `enabled_models` (unselected disabled) or Custom-Discover `selected_models` (adds subset only); options are mutually exclusive and MUST name listed Models.
- **Catalog enrichment**: `metadata_vendor` MUST name a known vendor and is the sole custom Catalog source. Neha MUST NOT infer vendors from URLs or Model names.
- **Protocols and defaults**: OpenAI Responses, Anthropic Messages, and Chat Completions (custom default) are supported. Connect defaults to explicit tool-calling, else newest nondeprecated tool-calling, else first deprecated tool-calling; refuse if none call tools.
- **Edits and batching**: Custom metadata and Model edits stay separate from key replacement, keeping overrides, ≥ 1 Model, and the Space default. Batch enablement keeps the Space default enabled and names it instead of failing.
- **Connection test**: Probes `/models` without mutating state or clearing entered keys. On OpenAI `404` without `/v1`, it MAY suggest `/v1`; unreadable listings report unsupported listing.
- **Discovery bounds**: Parses OpenAI and Anthropic listings, skips malformed entries, and filters non-chat utility IDs unless Catalog marks tool-capable (never emptying a non-empty list). Rejects responses > 4 MiB; multi-Space discovery MUST enforce egress and SSRF checks.
- **Catalog cache**: Ships an embedded models.dev snapshot cached under Space home, never in Record Events or Bot context. ETag refreshes keep the last good copy on failure and leave connected Models unchanged until refreshed.

## Resolution

Each capability resolves independently in order: explicit override, exact Catalog entry (`vendor` or `metadata_vendor` only), endpoint discovery, then conservative defaults (`tools = true`, `reads_images = false`, no thinking, unpriced).

- **Capability markers**: Any fallback capability marks `metadata unavailable`, and `deprecated` Models are skipped as defaults when alternatives exist. `reads_images` requires `image` input modality; attachment support alone does not grant it.
- **Overrides and thinking**: Overrides survive refresh, never rewrite Bot choices, and MUST NOT set the Space default's `tools` to `false`. Thinking overrides take unset, `Disabled`, or a protocol-valid complete `Mapping` (`off` sends no control; `thinks` is derived).
- **Capability gates**: Non-tool Models refuse Runs, non-image Models are blocked for screen-working Bots, and non-thinking Models refuse any thinking level. Pre-`off` records accept five legacy levels; thinking Models accept only stated levels.
- **Refresh and legacy**: Discover refreshes re-run `/models` + Catalog, offline Catalog reloads Catalog, and Custom-Named re-resolves Catalog only; failed refreshes change nothing. Local refreshes MUST report local metadata, and Legacy Models preserve values until reset.

## Pricing

- **Free vs unpriced**: Pricing resolves from override, exact Catalog cost, then unpriced (`None`). Unpriced-only summaries MUST show Unknown or a dash (never `$0.00`), while mixed summaries show cost with `+` and the unpriced count.
- **Authoritative cost**: Provider-reported exact cost overrides estimates (`reported`) for Personal and Space Models. Operator published pricing is always authoritative for Deployment Models.
- **Unpriced gates**: Operators MUST NOT publish unpriced Deployment Models (`$0` Free is allowed). Finite Space Member limits MUST refuse unpriced Space Models, while unlimited Members MAY use them.
- **Global Model pause**: Operators MAY pause all Deployment hosted Models globally, refusing calls before contacting Providers.

## Choosing and failure

- **Space default**: MUST come from a Space Provider or published Deployment Model, never Personal. Without one, positive [Deployment credit](../billing/product.md#credits-and-quotas) and an Operator default supply it automatically.
- **Lifecycle and failures**: Default changes, connects, refreshes, and removals never rewrite Bot choices or thinking levels; the Space default MUST stay enabled and call tools. Retired, paused, or missing Models accept Messages but fail Runs before calling a Model, reporting failure as a Message.
- **Thinking fallback**: Changing the Space default leaves Space thinking unchanged; Bots without an explicit level use Space default or closest accepted level (ties break cheaper).

## Gaps

- Signing in with a subscription plan instead of an API key is not yet specified.
