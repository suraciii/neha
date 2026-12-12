# Model

[product.md](product.md) states what Users connect and choose. This page states Provider adapter boundaries, metadata records, cost calculation, isolation, and client compatibility.

## Authority

Owned by model. It depends on [Space](../space/product.md) for Space and Personal Providers, [Bot](../bot/product.md) for the built-in loop, and [Billing](../billing/design.md#ledgers) for usage ledgers.

## Laws

1. Only the Space calls a Model; Provider credentials never reach a Computer.
2. Each adapter translates one Provider protocol to the shared vocabulary; retry and compaction stay outside it.
3. Failed Steps retry from their start; a started Model stream never resumes and partial output enters no context.
4. Every Model call—including compaction and failed attempts reporting tokens—records normalized Usage and immutable cost in [Billing's ledger](../billing/design.md#ledgers).
5. Provider-native continuation state is opaque, bound to its protocol, Provider, and Model, and never enters Chat or another Provider's call.
6. Deployment Provider credentials are sealed under the Control Plane key in the Host database and unsealed only in memory during upstream calls.

## Protocols

- **Protocol adapters**: Adapters cover OpenAI Chat Completions, OpenAI Responses, and Anthropic Messages. OpenAI-compatible Providers default to Chat Completions unless overridden, with vendor dialects applied by the adapter.
- **Thinking controls**: Effort values map to reasoning-effort fields, token budgets map to Anthropic thinking budgets, and empty values send no control. Per-protocol default tables materialize during resolve or replay; Runs use only recorded mappings and refuse unsupported levels or values before calling the Provider.
- **Tool-round continuation**: Anthropic Messages preserves a native thinking turn's recorded budget across tool rounds even after Model edits, falling back without native thinking if missing or exceeding the reply limit. Provider-native continuation state (reasoning items, signed thinking blocks) stores per Run and Step beside the reply and degrades cleanly on recovery if absent.
- **Reasoning capture**: Adapters MAY return display-only reasoning text and redaction state beside replies without re-sending them to Models. Providers reporting reasoning tokens without text produce a redacted empty capture; missing reasoning is never inferred.

| Protocol | Reasoning capture extraction |
| --- | --- |
| Anthropic Messages | Accumulated thinking text including final replies; redacted blocks set redacted flag and hide block data and signature |
| OpenAI Responses | Requests reasoning summary in output order; retries once without summary field before stream start if refused |
| OpenAI Chat Completions | Reads `reasoning_content` or `reasoning` deltas, preferring `reasoning_content` when both appear |

## Models

- **Resolution and emission**: Resolution runs on connect, refresh, and override edits per [Resolution](product.md#resolution), using exact `vendor` or `metadata_vendor` lookup only; Catalog thinking derives from the connection protocol. Override edits re-state only the affected Model on `neha.provider.models_updated`, keeping sibling identities and resolved values intact.
- **Replay and capability guards**: Replay of pre-mapping records materializes protocol defaults restricted to named levels (or five legacy levels without `off` when unnamed). `reads_images` requires `image` input modality (not `attachment`), and non-tool Models are refused before any Step starts.

### Thinking overrides

`ModelOverrides.thinking` is unset, `ThinkingOverride::Disabled`, or `ThinkingOverride::Mapping` (`thinks` is derived with no separate override).

- **Mapping validation**: `off` MUST carry no value, at least one non-`off` level MUST exist, Anthropic budgets MUST be at least 1,024 tokens, and OpenAI efforts MUST be text.
- **Default tool guard**: Setting the Space default Model's `tools` override to `false` MUST be refused, naming the Model and field.

### Metadata records

Metadata fields are optional additions preserving existing Event kind versions.

| Data | Stored contract |
| --- | --- |
| Resolved Model values | Limits and capabilities read by Runs |
| Model overrides | Sparse explicit differences; omitted when empty |
| Model source | `Catalog { vendor, model }`, `Discovered`, `Fallback`, or `Legacy` |
| Display metadata | Optional `display_name` (omitted when equal to `name`), `status`, `release_date` |
| Fallback disclosure | Optional `metadata_unavailable` when any capability used fallback |
| Provider metadata | Optional `metadata_vendor` and `discovery_mode` |

- **Legacy Event derivation**: Providers missing `discovery_mode` derive `Catalog` when `vendor` is set and `Discover` otherwise; Models missing `source` derive `Catalog` for vendor Providers and `Legacy` for custom Providers. Legacy Models keep replayed values until reset.

### Pricing and cost calculation

Monetary rates store as unsigned integers in micro-USD per 1,000,000 tokens (`$1.00 / 1M = 1_000_000`); recorded costs, savings, limits, and credits store as integer micro-USD. One authoritative server function computes cost using `u128` intermediate sums with half-up rounding:

```text
call_cost(usage, pricing):
  total_in = usage.uncached_input + usage.cache_read + usage.cache_write
  rates = pricing.context_over_200k if (total_in > 200_000 and tier exists) else pricing.base
  r_in = rates.input
  r_read = rates.cache_read ?? r_in
  r_write = rates.cache_write ?? r_in
  r_out = rates.output
  out_sum = if rates.reasoning exists:
    (usage.output - usage.reasoning) * r_out + usage.reasoning * rates.reasoning
  else:
    usage.output * r_out
  total = usage.uncached_input * r_in + usage.cache_read * r_read + usage.cache_write * r_write + out_sum
  cost = (total + 500_000) / 1_000_000
  savings = (usage.cache_read * max(0, r_in - r_read) + 500_000) / 1_000_000
```

### Personal provider isolation

- **Ownership and secret slot**: A Personal Provider records `owner: Some(user_id)` matching the `ProviderAdded` author. Its key lives in `space_secrets` under `provider:{provider_id}` and deletes on removal or Member departure.
- **Visibility**: `provider_list`, `model_list`, and realtime Event streams deliver Personal Providers and Events solely to their owner. Any other User, Admin, or Space Owner targeting them receives `not_found`.

### Deployment provider execution and debit

- **In-process seam**: Spaces resolve Deployment Models and credit balances in-process through the Control Plane seam with no streaming proxy hop, calling upstream directly with the in-memory unsealed key.
- **Idempotent debit**: After each call, the Space writes `usage_records` locally and submits an idempotent Control Plane debit keyed by `(space_id, run_id, step, call_kind, attempt)`. Unsynced debits reconcile on retry or start per [Billing](../billing/design.md#settlement-and-reconciliation).
- **Upstream error masking**: Upstream billing, auth, or rate-limit failures MUST surface a generic hosted-service-unavailable error without exposing upstream billing details or misreporting Space credit exhaustion.

### Client compatibility

| Capability flag | Fields exposed |
| --- | --- |
| `MODEL_PRICING_CAPABILITY` (`model_pricing`) | Model `pricing` and Personal Provider `owner` |
| `MODEL_METADATA_CAPABILITY` (`model_metadata`) | Provider `metadata_vendor`, `discovery_mode`; Model `source`, `overrides`, `display_name`, `status`, `release_date` |
| `MODEL_METADATA_FIELDS_CAPABILITY` (`model_metadata_fields`) | `metadata_unavailable` and per-field `field_sources` |

- **Legacy omitting**: Clients lacking a capability receive frames omitting its fields while keeping all existing resolved Model fields intact.
- **Legacy and sparse adds**: `ProviderAdd.models` converts full legacy `ModelSpec` entries into explicit overrides, including `thinks = false` (`Disabled`) and `tools = true`. New clients send sparse `ModelDeclaration` entries via `declarations`; `declarations`, `models`, and `discover` are mutually exclusive.
- **Discovery and selection fields**: `ProviderAdd.selected_models` filters discovered Models, refusing unknown names and keeping all when empty. `ProviderConnect.discover` sets `discovery_mode = Discover` and `metadata_vendor`, falling back to `Catalog` only on HTTP `404`/`405`/`501` or non-listing JSON, never auth or transport errors.
- **Enablement and preview**: `ProviderConnect` and `ProviderAdd` accept `enabled_models`, setting unselected Models to `overrides.enabled = Some(false)`. `ProviderPreview` accepts an optional `vendor` preset and reports `suggested_base_url` on an OpenAI `404` `/v1` sibling hit.

## Discovery

- **Protocol endpoints**: OpenAI protocols query `GET {base_url}/models` with Bearer auth, accepting `data` arrays or `models` maps (key as `name`). Anthropic queries `GET {root}/v1/models?limit=1000` with `x-api-key` and `anthropic-version` set to June 1, 2023, normalizing trailing `/v1` only on the listing URL.
- **Safety bounds**: Responses over 4 MiB MUST be rejected, and malformed entries MUST skip individually. Multi-Space discovery MUST reject redirects and environment proxies, deny loopback, and validate resolved destinations against deployment egress policy.

## The default Model

The Record keeps one Space default Model; any Event naming a new default clears the mark on every other Model. `neha.provider.models_updated` re-states the chosen Provider's Models and marks the default without changing the Space's default thinking level.

## Catalog

- **Caching and isolation**: The Catalog is an embedded versioned models.dev snapshot, not a Record Event. Local Spaces cache on disk while Standalone and Cluster keep it in memory; failed fetches keep the last good copy, and per-Model decoding skips malformed entries.
- **Protocol mapping and refresh**: Vendor `npm` packages map OpenAI to Responses, Anthropic to Messages, and OpenAI-compatible to Chat Completions; other packages stay visible but unconnectable. Fetched catalogs write atomically with ETag and timestamps, corrupt or incompatible caches fall back to the snapshot, and background refresh runs only when an existing cache exceeds its interval.
