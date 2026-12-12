# Model

## Authority

Owned by model. [Space](../space/product.md) holds Space and Personal Providers, [Bot](../bot/product.md) chooses a Model, and this page owns Model capabilities and pricing; [Billing](../billing/product.md) records Usage and settles charges.

## Laws

1. A Space MUST have at least one usable Space Provider or funded Deployment Model before a Bot inheriting the Space default can work.
2. A Bot uses exactly one Model at a time.
3. A Model's capabilities are known before a Bot receives work.
4. A Personal Provider's Models MUST run only on private Bots when the Acting User owns that Provider.
5. A Deployment Provider's API key MUST remain on the Control Plane and MUST NOT enter any Space database or backup.

## Provider scopes

| Scope | Owner | Who pays | Permitted users | Quota enforcement |
| --- | --- | --- | --- | --- |
| Personal | One User in a Space | That User | That User alone, on private Bots | None; never consumes Space or Deployment limits |
| Space | Space Owner or Admin | The Space | Every Member of the Space | [Space Member quota](../billing/product.md#credits-and-quotas) |
| Deployment | Operator on Control Plane | The Operator | Spaces with positive [Deployment credit](../billing/product.md#credits-and-quotas) | [Deployment credit](../billing/product.md#credits-and-quotas) and [Space Member quota](../billing/product.md#credits-and-quotas) |

- **Disabling Personal Providers**: A Space Admin MAY disable Personal Providers in Space Settings. While disabled, adding, editing, refreshing, and preflighting Personal Models fail, while owners MAY still remove them.
- **Departure cleanup**: A Personal Provider belongs to one Space and deletes when its owner leaves or is removed. Historical usage ledger rows remain intact.
- **Private Bot restriction**: Only a private Bot (`owner_only`, in no Group, and on no shared Board) MAY use a Personal Model; a User's solo Board MAY include it. Sharing the Bot, adding it to a Group or shared Board, or sharing its solo Board MUST be refused until switched to a Space or Deployment Model.

## Providers

Admins connect Space Providers, Users connect Personal Providers when allowed, and Operators connect Deployment Providers on the Control Plane in one of three modes.

| Mode | Required input | Connection behavior |
| --- | --- | --- |
| Catalog | Vendor choice and API key | Uses vendor preset URL and protocol; discovers `/models` enriched by Catalog, falling back to Catalog only when listing is unsupported or offline mode is requested |
| Custom-Discover | Base URL, protocol, optional API key, optional `metadata_vendor` | Discovers Models via the endpoint's `/models` listing |
| Custom-Named | Base URL, protocol, optional API key, named Models, optional `metadata_vendor` | Registers the named Models directly without calling `/models` |

- **Subset selection**: Catalog and Custom-Discover MAY pass `enabled_models` (unselected Models store `enabled = false`); Custom-Discover MAY instead pass `selected_models` to add only that subset. Every named Model MUST exist in the listing, and the two options are mutually exclusive.
- **Catalog enrichment**: `metadata_vendor` is the sole way a custom Provider inherits Catalog metadata and MUST name a known vendor. Neha MUST NOT infer vendors from endpoint URLs or Model names.
- **Protocol and eligibility**: Catalog connections require a supported protocol (OpenAI Responses, Anthropic Messages, or Chat Completions), a usable base URL, and a tool-calling Model. Ineligible vendors stay visible for explicit URL or protocol entry, and Advanced settings override protocol (default Chat Completions) or base URL.
- **Default selection on connect**: Catalog connections default to the newest `release_date` nondeprecated tool-calling Model. Custom connections honor an explicit tool-calling default, else newest `release_date` nondeprecated tool-calling (then discovery order), else first tool-calling if all are deprecated, and refuse if none call tools.
- **In-place edits**: An Admin MAY edit a custom Provider's name, HTTP(S) base URL with host, protocol, or known `metadata_vendor`; key replacement is a separate write. Adding or removing custom Models preserves kept identities and overrides, resolves added Models normally, keeps at least one Model, refuses removing the Space default, and emits one update Event.
- **Batch enablement**: An Admin MAY enable or disable multiple Models of one Provider together; the Space default stays enabled and is named instead of failing the batch. Refresh follows [Refresh](#refresh).

### Connection test

- **Non-mutating probe**: Testing a saved Provider (edit permission) or draft (connect permission) reads one `/models` response and stores nothing. A failed test MUST NOT clear an entered key.
- **OpenAI `/v1` probe**: For OpenAI protocols, a `404` on a base URL without trailing `/v1` MAY retry the `/v1` sibling and suggest that address. If both return `404`, or the base already ends in `/v1`, the test reports an unsupported listing rather than not found.
- **Unsupported listing**: An endpoint returning no readable listing reports an unsupported listing rather than unreachable, so manual Models can still connect.

## Catalog

- **Embedded snapshot**: Neha ships a models.dev catalog snapshot listing vendors, protocol compatibility, Model limits, and capabilities.
- **Data boundary**: The Catalog is cached data under the Space home, never Record Events, Chats, or Bot context. Offline Spaces use the embedded snapshot.
- **ETag refresh**: Background or explicit Catalog refreshes send the cached ETag, keep the last known good copy on failure, and never block Space start. Background updates change no connected Model until an Admin refreshes the Provider.

## Models

Each Model carries its API `name`, Provider, resolved capabilities, and display metadata.

### Resolution

Each field resolves independently in priority order: explicit Model override, exact Catalog entry (via `vendor` or `metadata_vendor` only), endpoint discovery, then conservative default.

| Field | Catalog value | Endpoint discovery | Conservative default | Overridable |
| --- | --- | --- | --- | --- |
| `name` | Model ID | Required listing ID | Required | No |
| `display_name` | Catalog `name` | Optional | Same as `name` | No |
| `context_limit` | `limit.context` | Optional | 128,000 | Yes |
| `max_output` | `limit.output` | Optional | 8,192 | Yes |
| `reads_images` | Input modalities include `image` | Not disclosed | `false` | Yes |
| `tools` | `tool_call` | Not disclosed | `true` | Yes |
| `thinking` | Reasoning options and protocol | Not disclosed | None | Yes |
| `status` | Catalog status | Not disclosed | None | No |
| `release_date` | Catalog release date | Not disclosed | None | No |
| `pricing` | Catalog `cost` (micro-USD / 1M tokens) | Not disclosed | Unpriced (`None`) | Yes |

- **Field sources and markers**: Sources are `Catalog`, `Discovered`, `Fallback`, or `Legacy`; `name` is the API identifier while `display_name` is a label. Any fallback capability marks the Model `metadata unavailable`, and `deprecated` Models are skipped as defaults while eligible alternatives exist.
- **Image modality**: `reads_images` requires `image` in Catalog input modalities; file attachment support alone does not grant image input.

### Overrides

- **Field overrides**: An Admin MAY set or reset any overridable field on any Model; overrides survive refresh and resets restore the next source. Overrides never rewrite a Bot's choice, and the Space default's `tools` override MUST NOT be `false`.
- **Thinking overrides**: Thinking levels map to Provider API effort, token budget, or none (`off` and empty values send no control), derived from Catalog reasoning options and connection protocol. Thinking accepts one override: `Disabled`, a protocol-valid complete `Mapping`, or unset to inherit (`thinks` is derived).
- **Capability gates**: Pre-`off` Model records accept their five legacy levels; non-thinking Models accept no level, and thinking Models accept only stated levels. Non-image Models are marked in pickers and blocked for screen-working Bots; non-tool Models refuse Runs.

### Endpoint discovery

- **Listing formats**: Live-discovered Catalog and Custom-Discover Providers accept OpenAI `data` arrays, `models` maps, and Anthropic listings, supplying only discovery fields in [Resolution](#resolution). Malformed entries skip individually.
- **Utility filtering**: Discovery filters obvious non-chat utility and media IDs (embeddings, audio/TTS/Whisper, image/video generation, moderation) unless Catalog marks them tool-capable. It never discards an entire non-empty listing if every entry matches.
- **Transport bounds**: Responses over 4 MiB are refused. Multi-Space discovery MUST enforce egress and SSRF protections.

### Refresh

| Mode | Refresh behavior |
| --- | --- |
| Discover (Catalog or Custom-Discover) | Re-runs `/models` discovery enriched by Catalog. Matching names keep identity and overrides (including disabled); Catalog drops fall back, endpoint drops retire. |
| Catalog (offline or unsupported listing) | Reloads vendor Catalog Models. Matching names keep identity and overrides; new Models start without overrides; removed Models retire. |
| Custom-Named | Skips `/models`. Named Models keep identity and overrides; Catalog metadata re-resolves; Legacy values stay unchanged until reset. |

- **Failure and disclosure**: A failed refresh changes no Models. Catalog and Custom-Named refreshes read local metadata and MUST report that instead of claiming an endpoint refresh.

### Legacy records

- **Legacy preservation**: A custom Model record lacking source metadata is `Legacy` and keeps its resolved values across refreshes until explicitly reset.
- **Older clients**: A legacy client's full `ModelSpec` converts into explicit overrides, including deserialization defaults, preserving its prior capabilities.

### Pricing

- **Price resolution**: Pricing resolves in order: explicit pricing override, exact Catalog `cost`, then unpriced (`None`).
- **Free vs unpriced**: Explicit `$0` Free (`input = 0`, `output = 0`) is distinct from unpriced (`None`), which records tokens with zero cost and status `unpriced`. Summaries of only unpriced calls MUST show Unknown or a dash (never `$0.00`); mixed summaries show cost with `+` and keep the unpriced count.
- **Authoritative cost**: For Personal and Space Models, Provider-reported exact cost overrides rate estimation with status `reported`. For Deployment Models, Operator published pricing is always authoritative.
- **Unpriced gates**: Operators MUST NOT publish unpriced Deployment Models (`$0` Free is allowed). Under a finite Space Member monthly limit, unpriced Space Models MUST be refused until priced or marked Free (`$0`), while unlimited Members MAY use them.

## Usage and credit

- **Billing boundary**: [Billing](../billing/product.md) owns usage ledgers, Deployment credits, and Space Member limits; every Model call records Usage and charge attributed to the Acting User. This page owns pricing and Provider-level refusals.
- **Global Model pause**: An Operator MAY pause all Deployment hosted Models across the Deployment, refusing every Deployment Model call before contacting the Provider.

## Choosing

- **Space default**: A Space default Model MUST come from a Space Provider or published Deployment Model, never a Personal Provider. Without an explicit Space default, positive [Deployment credit](../billing/product.md#credits-and-quotas) and an Operator Deployment default automatically supply the default.
- **Changing the default**: Admins set the default in [Settings](../client/product.md#settings) or via [`neha model default`](../cli/product.md#command-groups); per-Provider defaults reflect the Space default. Changing the default Model leaves the Space thinking level unchanged (it comes from a Provider connection).
- **Non-rewriting lifecycle**: Default changes, connects, refreshes, and removals never rewrite a Bot's chosen Model or thinking level and are never refused because a Bot would stop working. Removing a Provider deletes its Models and key, possibly leaving no Space default.
- **Retired or missing Models**: A Bot whose Model or Provider disappears keeps its choice and still accepts Messages. Its next Run (including queued Runs) fails before calling a Model and explains why.
- **Enablement and pause checks**: A default Model MUST stay enabled and call tools; writes violating this refuse and record nothing. Paused Providers or Models cannot be chosen and fail Runs before Model calls until re-enabled; Runs re-check availability and thinking at start and resume.

| Thinking level | Meaning |
| --- | --- |
| Off | No reasoning control; Provider decides |
| Minimal | Fastest and cheapest |
| Low, Medium, High | More thought, latency, and cost |
| Max | Maximum thought offered by the Model |

- **Thinking resolution**: A Bot's level applies to every Step; non-thinking Models refuse any level. A Bot without its own level uses the Space default or the closest accepted level (ties break cheaper), and `SpaceSettings.default_thinking` reports the resolved default level.

## Failure

When a Provider fails, runs out, or its Model is missing, the Run fails before calling a missing Model and the Bot reports the failure as a Message.

## Gaps

- Signing in with a subscription plan instead of an API key is not yet specified.
