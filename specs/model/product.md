# Model

## Authority

Owned by model. [Space](../space/product.md) holds the Providers, [Bot](../bot/product.md) chooses a Model, and this page owns the Model price. [Billing](../billing/product.md) records Usage and settles every charge.

## Laws

1. A Space MUST have at least one usable Space Provider or funded Deployment Model before a Bot following the Space default can work.
2. A Bot uses exactly one Model at a time.
3. A Model's capabilities are known before a Bot is given work.
4. A Personal Provider's Models MUST be used only by private Bots when the Acting User is the Provider's owner.
5. A Deployment Provider's API key MUST remain on the Control Plane and MUST NOT enter any Space database or backup.

## Provider scopes

Every Provider belongs to one of three scopes:

| Scope | Owner | Who pays | Permitted users | Quota enforcement |
| --- | --- | --- | --- | --- |
| Personal | One User in a Space | That User | That User alone, on private Bots | None; never consumes Space or Deployment limits |
| Space | Space Owner or Admin | The Space | Every Member of the Space | [Space Member quota](../billing/product.md#credits-and-quotas) |
| Deployment | Operator on the Control Plane | The Operator | Spaces with positive [Deployment credit](../billing/product.md#credits-and-quotas) | [Deployment credit](../billing/product.md#credits-and-quotas) and [Space Member quota](../billing/product.md#credits-and-quotas) |

A Space Admin MAY disable Personal Providers for the Space in Space Settings. When disabled, Users MUST NOT add, edit, or refresh Personal Providers, and existing Personal Models fail preflight until re-enabled; Users MAY still remove their Personal Providers.

A Personal Provider belongs to one Space and is deleted when its owner leaves or is removed from that Space. Its historical usage ledger entries stay intact.

Only a private Bot (`owner_only` access, in no Group, and on no shared Board) MAY choose a Personal Model. A User's solo Board MAY include their own Personal-Model Bot.

Sharing a Bot, adding it to a Group or shared Board, or sharing a solo Board that contains it MUST be refused until its owner selects a Space or Deployment Model.

## Providers

An Admin connects a Space Provider, a User connects a Personal Provider when allowed, and an Operator connects a Deployment Provider on the Control Plane, each in one of three modes.

| Mode | What an Admin gives | What Neha does |
| --- | --- | --- |
| Catalog | Picks a vendor and supplies its API key | Uses the vendor's preset address and protocol, discovers live Models through `/models` enriched by that vendor's Catalog metadata, and falls back to the Catalog list only when the endpoint exposes no readable listing (or when offline Catalog mode is requested) |
| Custom-Discover | Supplies an address, a protocol, any required API key, and an optional `metadata_vendor` | Discovers Models through the endpoint's `/models` |
| Custom-Named | Supplies an address, a protocol, any required API key, named Models, and an optional `metadata_vendor` | Uses the named Models without calling `/models` |

A Catalog or Custom-Discover connection MAY pass `enabled_models` to enable only a named subset while recording the remaining Models as disabled (`enabled = false`). A Custom-Discover connection MAY instead pass `selected_models` to add only that subset.

Each named Model MUST appear in the resolved listing; Neha refuses an unknown name instead of dropping it silently. `selected_models` and `enabled_models` are mutually exclusive.

For a custom Provider, `metadata_vendor` is the only way to inherit Catalog metadata. It MUST name a Catalog vendor; an unknown vendor is refused. Neha MUST NOT infer a vendor from the endpoint's URL or search the Catalog by Model name.

A Catalog Provider MUST resolve to a protocol Neha implements: OpenAI Responses, Anthropic Messages, or Chat Completions. It MUST also name a usable base URL and at least one Model that calls tools.

A vendor without those stays visible in the Catalog. An Admin can connect it only by supplying an explicit address or a supported protocol.

Under Advanced, a connection names its protocol: Chat Completions, which is the default, OpenAI Responses, or Anthropic Messages. It can also override the base address.

Refresh follows the Provider's mode, as [Refresh](#refresh) states.

A fresh Catalog connection defaults to a nondeprecated Model that calls tools, preferring the newest `release_date`.

A custom Provider chooses its default Model by these rules:

- An explicitly named default Model MUST call tools.
- Otherwise, Neha chooses a nondeprecated Model that calls tools, preferring the newest `release_date` and then discovery order.
- If every Model is deprecated, Neha chooses the first Model that calls tools.
- A custom Provider with no Model that calls tools cannot connect.

An Admin MAY edit a custom Provider in place: its name, base address, protocol, or `metadata_vendor`. A key replacement stays its own write. An edit MUST reject an address that is not an HTTP(S) URL with a host and MUST reject a `metadata_vendor` outside the Catalog.

An Admin MAY add or remove Models of a custom Provider without replacing the Provider. A kept Model MUST keep its identity and overrides. An added Model resolves through the same layers as a connection.

Removing the Space's default Model MUST be refused, and a Provider MUST keep at least one Model. One edit records one Models update, not one event per Model.

An Admin MAY enable or disable several Models of one Provider in one write. The Space's default Model MUST stay enabled; the answer names it instead of failing the batch.

### Connection test

An Admin MAY test a saved Provider or an unsaved draft before saving it. A test reads one `/models` answer and stores nothing; a failed test MUST NOT clear an entered key. Testing a saved Provider requires the same permission as editing it, and testing a draft requires the permission to connect one.

For an OpenAI protocol, a `404` on a base URL whose path does not end in `/v1` MAY retry the `/v1` sibling and report the address to adopt. When both listings answer `404`, or the base already ends in `/v1`, the result is an unsupported listing rather than not found.

An endpoint that answers without a readable listing is reported as an unsupported listing, not as an unreachable endpoint: a manual Model can still connect.

## Catalog

Neha ships a complete models.dev catalog snapshot. It names every vendor, whether Neha can speak its protocol, and each Model's limits and capabilities.

The Catalog is data, not a record: it never enters the Chats, the Messages, or a Bot's context. A Space caches the Catalog under its home and MAY refresh it in the background or on an explicit refresh.

A Catalog refresh uses the cached ETag, keeps the last known good Catalog when the network or the answer fails, and never blocks the Space's start. A fresh offline Space uses the built-in snapshot.

A background Catalog update changes no connected Model until an Admin refreshes the Provider.

## Models

Each Model has a `name`, its Provider, resolved capabilities, and display metadata.

### Resolution

Neha resolves each field independently in this order: explicit Model override, exact Catalog entry, endpoint discovery, then conservative default. Catalog lookup uses only the Provider's explicit `vendor` or `metadata_vendor`.

| Field | Catalog value | Endpoint discovery | Conservative default | Overridable |
| --- | --- | --- | --- | --- |
| `name` | Model ID | Required listing ID | Required | No |
| `display_name` | Catalog `name` | Optional | Same as `name` | No |
| `context_limit` | `limit.context` | Optional | 128,000 | Yes |
| `max_output` | `limit.output` | Optional | 8,192 | Yes |
| `reads_images` | Input modalities include `image` | Not disclosed | `false` | Yes |
| `tools` | `tool_call` | Not disclosed | `true` | Yes |
| `thinking` | Reasoning options and Provider protocol | Not disclosed | None | Yes |
| `status` | Catalog status | Not disclosed | None | No |
| `release_date` | Catalog release date | Not disclosed | None | No |
| `pricing` | Catalog `cost` rates (micro-USD per 1M tokens) | Not disclosed | Unpriced (`None`) | Yes |

A field's source is the exact Catalog entry (`Catalog`), endpoint discovery (`Discovered`), the conservative default (`Fallback`), or an old custom record (`Legacy`), in the order above. `name` is always the Provider API's Model identifier; `display_name` is only a label.

Neha marks a Model `metadata unavailable` when any capability resolves to a conservative default. A deprecated Model is marked `deprecated` and is not chosen as a default while an eligible alternative exists.

The Catalog's image capability comes from its input modalities: a Model reads images only when `image` is among them. File attachment support alone does not make a Model an image reader.

### Overrides

An Admin MAY set or reset any overridable field on any Model, including a Catalog Model. An override changes only that field and survives refresh; resetting it restores the next source or conservative default.

An override or reset never rewrites a Bot's Model or thinking level. A default Model's `tools` override MUST NOT be `false`.

A thinking Model states its thinking levels. Each level names the value its Provider API receives: an effort value, a token budget, or none. A level with no value, and `off`, send no reasoning control.

A Catalog Provider's Models derive thinking from the Catalog's reasoning options and the protocol the connection speaks. Thinking has one override with two explicit forms:

- `Disabled` resolves to no thinking.
- `Mapping` supplies the complete level-to-API mapping and MUST be valid for the connection's protocol.
- An unset thinking override inherits; `thinks` is derived from resolved thinking and has no separate override.

A Model's record written before `off` existed accepts the five levels of its time.

A Model that cannot think has no level; a Model that can think accepts exactly the levels it states.

A Model that cannot read images is marked in every picker, and a Bot that works a screen cannot choose it. A Model that cannot call tools refuses a run.

### Endpoint discovery

Live-discovered Catalog and Custom-Discover Providers use enhanced `/models` discovery. Neha accepts OpenAI `data` arrays and `models` maps, and Anthropic model listings.

Discovery filters obvious non-chat utility and media Model identifiers (such as embeddings, audio/TTS/Whisper, image/video generation, and moderation endpoints) unless the vendor's Catalog marks that identifier as tool-capable, and never discards an entire non-empty listing if every entry matches.

Discovery supplies only the fields marked in the [resolution table](#resolution). A malformed entry is skipped without discarding valid entries.

A response larger than 4 MiB is refused. Discovery on a multi-Space deployment MUST apply egress and SSRF protections.

### Refresh

An Admin can refresh a Provider's Models. Refresh follows the Provider's recorded discovery mode.

| Mode | Refresh behavior |
| --- | --- |
| Discover (Catalog or Custom-Discover) | Calls enhanced `/models` discovery again and enriches matches with the Provider's Catalog vendor or `metadata_vendor`. Same-name Models keep their identity and overrides (including disabled Models); Catalog removal falls back to discovery or defaults; endpoint removal retires the Model. |
| Catalog (offline or unsupported listing) | Reloads the vendor's Catalog Models. Same-name Models keep their identity and overrides; new Models start with no overrides; removed Models retire. |
| Custom-Named | Does not call `/models`. Named Models keep their identity and overrides; Catalog metadata is resolved again; Legacy values stay unchanged until reset. |

A failed refresh changes no Models.

A Catalog or Custom-Named refresh reads local metadata and MUST say so; it MUST NOT claim to have refreshed the endpoint.

### Legacy records

A Model record without source metadata from a custom Provider is a Legacy Model. Neha preserves its resolved values across refresh until an Admin resets its overrides.

An older client's complete `ModelSpec` becomes explicit overrides, including values supplied by deserialization defaults. Its connection therefore keeps its previous capabilities.

### Pricing

Model pricing resolves independently in this order: explicit pricing override, exact Catalog `cost` entry, then unpriced (`None`).

An explicit `$0` free price (`input = 0`, `output = 0`) is distinct from unpriced (`None`). Unpriced calls record tokens normally, record zero cost, and carry pricing status `unpriced`.

A cost summary that covers only unpriced calls MUST show Unknown or a dash, never `$0.00`. A summary that mixes priced and unpriced calls MUST show the recorded cost with a plus suffix and MUST keep the unpriced call count.

For Personal and Space Models, a Provider response that natively reports exact call cost overrides rate-table estimation with status `reported`. For Deployment Models, the Operator's published Model pricing is always authoritative.

An Operator MUST NOT publish an unpriced Deployment Model for Space consumption. Explicit `$0` free Deployment Models are permitted.

Under a Space Member's finite monthly spending limit, Neha MUST refuse calls to an unpriced Space Model until an Admin sets its price or marks it Free (`$0`). Explicit `$0` free Space Models are permitted; Members without a finite monthly limit MAY still use unpriced Space Models.

## Usage and credit

[Billing](../billing/product.md) owns the immutable usage ledgers, the Deployment credit balance, and the Space Member monthly limit. Every Model call records its Usage and charge there, attributed to the Run's Acting User.

The Operator MAY pause all Deployment hosted Models for the whole Deployment. A paused Deployment refuses every Deployment Model call before the Provider is called.

This page owns the Model price and the Provider-level refusals. Billing owns the balance, the limit, and the drain a refusal starts.

## Choosing

The Space has a default Model and thinking level. Every Bot uses them unless its owner chooses a Model and a thinking level for that Bot.

A Space default Model MUST come from a Space Provider or a published Deployment Model. A Personal Model MUST NOT be set as the Space default.

When a Space has no explicit Space default Model, positive [Deployment credit](../billing/product.md#credits-and-quotas), and an Operator-configured Deployment default Model, the Space automatically uses that Deployment default Model.

An Admin changes the default Model in [Settings](../client/product.md#settings) or with [`neha model default`](../cli/product.md#providers). Each Provider's default Model is the Space's default Model, and a Provider that does not offer it marks no default.

Changing the default Model changes no thinking level; the Space's default level comes from a Provider connection.

The new default takes over every Bot that inherits it. A Bot with a Model of its own is untouched. Changing a default never rewrites a Bot's choice: a Model that is gone leaves the Bot's choice in place, and the next Run says why it cannot start.

Connecting, refreshing, or removing a Provider never rewrites a Bot's own Model or thinking level, and no such write is refused because a Bot could no longer run.

A Bot whose Model retires or loses its Provider keeps that Model and its thinking level. Its next Run fails before a Model call, and the Bot says which Model is gone and what to do.

A Message is accepted and answered that way, never refused at send. A Run already queued when the Model goes fails at its start, and the choice stays until its owner chooses another Model.

Removing a Provider removes its Models and saved key. A Bot that used one of them fails as above. The Space can then have no default Model.

A default Model MUST be enabled and call tools. A Provider connection, refresh, or default change that would leave the default paused or unable to call tools is refused and records nothing.

A paused Provider or Model MUST NOT be chosen for a Bot or for the Space default. Creating or changing a Bot to one is refused, and a Run already using one fails before a Model call. Enabling it again makes the same choice usable without another write.

A Run starts only while its Bot's Model is connected, can call tools, and accepts the Bot's thinking level. Otherwise the Run fails before a Model call and the Bot says why. A Run that waits for an answer checks its Model again when it continues; a Provider removed meanwhile fails it.

| Thinking level | What it means |
| --- | --- |
| Off | No reasoning control; the Provider decides |
| Minimal | Fastest and cheapest |
| Low, Medium, High | More thought, more time, more cost |
| Max | The most thought the Model offers |

A Bot's level applies to every step of its runs. A Model marked as not thinking refuses a Bot that asks for a level. A Bot without its own level uses the Space's default, or the closest level its Model accepts, and two equally close levels resolve to the cheaper one.

`SpaceSettings` reports `default_thinking`, the level that resolves for a Bot following the Space's defaults. Clients display this resolved level rather than only the stored preference.

## Failure

When a Provider fails or runs out, the Bot says so as a Message and the work is done.

When a Bot's Model or its Provider is gone, the next Run fails before a Model call and the Bot says so.

## Gaps

- Signing in with a subscription plan instead of an API key is not yet specified.
