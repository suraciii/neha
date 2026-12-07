# Model

[product.md](product.md) states what a User connects and chooses. This page states what the Space requires of every provider adapter.

## Authority

Owned by model. It depends on [Space](../space/product.md) for the Providers a Space holds and on [Bot](../bot/product.md) for the built-in loop that calls a Model.

## Laws

1. Only the Space calls a Model, and a Provider's credential never reaches a Computer.
2. An adapter translates between one provider protocol and the shared vocabulary. Retry and compaction stay outside it.
3. A failed step is retried from its start. A stream the Model has begun is never resumed, and its partial output enters no context.
4. Every run records the usage a Provider reports, in one normalized form.
5. A step MAY carry provider-native continuation state to the next step. It is opaque, bound to the protocol, Provider, and Model that produced it, and never enters the Chat or another Provider's call.

These Laws bind every Bot's built-in loop.

## Protocols

An adapter exists for OpenAI Chat Completions, for OpenAI Responses, and for Anthropic Messages. An OpenAI-compatible Provider is given the protocol it speaks, Chat Completions unless an Admin names another, and an adapter applies its vendor's dialect.

An adapter sends the value the Model's record names for the Bot's thinking level. An effort value becomes the protocol's reasoning-effort field, a token budget becomes Anthropic Messages' thinking budget, and no value sends no reasoning control.

Each protocol has one default table of values. Neha materializes those values when it resolves a Model or replays a record written before they existed; a Run uses only the Model's recorded mapping.

A level the Model does not accept, or a value its protocol cannot send, refuses the step before the Provider is called.

Anthropic Messages keeps a tool round on the budget its native thinking turn recorded, even after the Model's values change. A tool round whose recorded budget is missing or no longer fits the reply limit continues without the native thinking turn.

The provider-native output a later tool step needs, such as a reasoning item or a signed thinking block, is kept per run and step beside the reply. Recovery uses it when it is still available and otherwise continues without it.

An adapter MAY return a normalized reasoning capture beside the reply: the text a Provider exposes, and whether the Provider hid it. The capture is display data; it never enters a later Model request.

- Anthropic Messages reads the accumulated thinking text, including a final reply with no tool call. A redacted thinking block sets the capture redacted and exposes no block data or signature.
- OpenAI Responses requests a reasoning summary and reads the summary text in output order. A Provider that refuses the summary field gets one retry without it before a stream starts.
- OpenAI Chat Completions reads `reasoning_content` or `reasoning` deltas, preferring `reasoning_content` when both appear.

A Provider that reports reasoning tokens but returns no text yields a redacted capture with no text. Missing reasoning is never inferred or reconstructed.

## Models

Neha resolves a Model by [Resolution](product.md#resolution) when its Provider connects or refreshes, and when an Admin sets or resets an override. The Provider record stores resolved values, sparse overrides, source, and display metadata; a Run reads only those resolved values.

Catalog lookup is exact under the Provider's explicit `vendor` or `metadata_vendor`. The resolver MUST NOT inspect endpoint URLs or search other Catalog vendors.

A Catalog connection derives its Models' thinking from the connection's protocol, never the vendor's own, so an Advanced override decides what a level sends.

An override or reset re-states only the affected Model on `neha.provider.models_updated`. It keeps every sibling's identity and resolved values.

A Model's thinking levels and the value each sends are part of its record. A replay materializes values for a record written before they existed: the protocol's defaults restricted to the levels it names, and the five levels of its time when it names none, never `off`.

The catalog's `attachment` flag says a file can be attached, not that the Model reads images. Image input comes only from an `image` entry in the catalog's input modalities; a Model with no modalities reads no images.

A Model that cannot call tools never enters the loop. The loop's tool schemas are its only way to act, so a text-only Model is refused before a step starts.

### Thinking overrides

`ModelOverrides.thinking` has three states: unset, `ThinkingOverride::Disabled`, and `ThinkingOverride::Mapping`. `thinks` is derived from the resolved thinking value and has no override field.

`Mapping` MUST satisfy the connection protocol:

- `off` carries no value.
- At least one level other than `off` is present.
- Anthropic Messages budgets are at least 1024 tokens.
- OpenAI effort values are text.

An override that sets the default Model's `tools` to `false` MUST be refused. The refusal names the Model and field.

### Metadata records

New Provider and Model metadata fields are optional additions to existing Events. They MUST preserve the existing Event kind version.

| Data | Stored contract |
| --- | --- |
| Resolved Model values | Existing limits and capabilities used by Runs |
| Model overrides | Sparse explicit differences; an empty override set is omitted |
| Model source | `Catalog { vendor, model }`, `Discovered`, `Fallback`, or `Legacy` |
| Display metadata | Optional `display_name`, `status`, and `release_date`; `display_name` is omitted when it equals `name` |
| Fallback disclosure | Optional `metadata_unavailable` is true when any capability used the conservative fallback |
| Provider metadata | Optional `metadata_vendor` and `discovery_mode` |

A resolved Model's source is `Catalog` for an exact Catalog match, `Discovered` for endpoint metadata, `Fallback` for defaults, and `Legacy` for an old custom record.

An old Provider Event without `discovery_mode` derives Catalog when `vendor` is present and Discover otherwise. An old Model without `source` derives Catalog for a vendor Provider and Legacy for a custom Provider.

Legacy Models keep their replayed values until an explicit reset.

### Client compatibility

A client that declares `MODEL_METADATA_CAPABILITY` (`model_metadata`) receives the new metadata fields. A client that does not receives the existing Provider and Model shape.

A client that declares `MODEL_METADATA_FIELDS_CAPABILITY` (`model_metadata_fields`) also receives `metadata_unavailable` and per-field `field_sources`. A reader that declares only the first capability keeps the shape it was written for.

For that older shape, `ProviderAdded` and `ProviderModelsUpdated` MUST omit these fields:

| Scope | Omitted fields |
| --- | --- |
| Provider | `metadata_vendor`, `discovery_mode` |
| Model | `source`, `overrides`, `display_name`, `status`, `release_date`, `metadata_unavailable` |

Existing resolved Model fields remain present in both shapes.

`ProviderAdd.models` continues to accept complete legacy `ModelSpec` values. Every concrete value becomes explicit override metadata, including omitted `thinks = false` as `ThinkingOverride::Disabled` and omitted `tools = true` as a tools override.

New clients send sparse `ModelDeclaration` values, each pairing a required `name` with optional overrides. `declarations`, legacy `models`, and `discover` are mutually exclusive.

`ProviderAdd.selected_models` is an optional name list used only with `discover`: the server filters the discovered Models to those names, refuses a name absent from the endpoint's answer, and resolves the subset by the same four layers. An empty list keeps every discovered Model.

## Discovery

OpenAI Chat Completions and OpenAI Responses discovery sends `GET {base_url}/models` with Bearer authorization. It accepts a standard `data` array or an enhanced `models` object map; a map key is the Model `name`.

Anthropic Messages discovery sends `GET {root}/v1/models?limit=1000` with `x-api-key` and `anthropic-version` set to June 1, 2023. Only the listing URL normalizes an optional trailing `/v1`; the saved base URL is unchanged.

Neha MUST reject a response body larger than 4 MiB. A malformed Model entry MUST be skipped without discarding valid entries.

Discovery on a multi-Space deployment MUST reject redirects and environment proxies, deny loopback destinations, and validate every resolved destination against the deployment's egress policy.

## The default Model

The record names one default Model for the whole Space, and an Event that names one clears the mark on every other Model.

An Admin's choice arrives as a `neha.provider.models_updated` Event on the chosen Model's Provider, which re-states that Provider's Models and names the default one. The Event changes no thinking level; the Space's default level comes from a Provider connection.

## Catalog

The catalog is a versioned data file, not a record Event. A build embeds a full models.dev snapshot.

A Local Space reads the cached copy under its home when one is usable; Standalone and Cluster keep the catalog cache in memory. A failed fetch leaves the last known good catalog in place.

Catalog decoding isolates each Model. A malformed Model entry is skipped without rejecting its vendor or the rest of the catalog.

The catalog maps a vendor's `npm` package to one protocol: OpenAI to Responses, Anthropic to Messages, and OpenAI-compatible to Chat Completions. A vendor with another package is visible but not connectable.

A fetched catalog is written atomically beside its ETag and timestamps. A cache that is corrupt, has another version, or lacks Providers or Models is ignored in favor of the snapshot. Background refresh runs only for an existing cache older than the configured interval.
