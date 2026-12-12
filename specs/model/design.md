# Model

[product.md](product.md) states what Users connect and choose. This page states adapter boundaries, key and egress isolation, normalization contracts, and billing seams.

## Authority

Owned by model. It depends on [Space](../space/product.md) for Space and Personal Providers, [Bot](../bot/product.md) for the built-in loop, and [Billing](../billing/design.md#ledgers) for usage ledgers.

## Laws

1. Only the Space calls a Model; Provider credentials never reach a Computer.
2. Each adapter translates one Provider protocol to the shared vocabulary; retry and compaction stay outside it.
3. Failed Steps retry from their start; a started Model stream never resumes and partial output enters no context.
4. Every Model call—including compaction and failed attempts reporting tokens—records normalized Usage and immutable cost in [Billing's ledger](../billing/design.md#ledgers).
5. Provider-native continuation state is opaque, bound to its protocol, Provider, and Model, and never enters Chat or another Provider's call.
6. Deployment Provider credentials are sealed under the Control Plane key in the Host database and unsealed only in memory during upstream calls.

## Protocols and normalization

- **Adapters and thinking**: Thin adapters cover OpenAI Chat Completions (custom default), OpenAI Responses, and Anthropic Messages with vendor dialects. Per-protocol thinking defaults materialize on resolve/replay; Runs read recorded mappings only, requiring empty `off`, ≥ 1 non-`off` level, Anthropic budgets ≥ 1,024 tokens, and text OpenAI efforts.
- **Tool-round continuation**: Anthropic Messages preserves a native thinking turn's recorded budget across tool rounds even after Model edits, falling back if missing or over reply limits. Opaque continuation state stores per Run/Step and degrades cleanly on recovery.
- **Reasoning capture**: Display-only reasoning and redaction state never re-send to Models; reasoning tokens without text emit an empty redacted capture, never inferred.

| Protocol | Extraction |
| --- | --- |
| Anthropic Messages | Thinking text including final replies; redacted blocks set flag and hide data/signature |
| OpenAI Responses | Requests summary in output order; retries once without summary before stream start if refused |
| OpenAI Chat Completions | Reads `reasoning_content` or `reasoning` deltas, preferring `reasoning_content` |

## Resolution, pricing, and compatibility

- **Resolution and defaults**: Resolution runs on connect, refresh, and override edits per [Resolution](product.md#resolution), updating only affected Models. The Record keeps one Space default Model without altering Space default thinking on changes.
- **Compatibility**: Unnegotiated clients omit newer pricing and metadata fields while keeping resolved fields; legacy `ModelSpec` maps to explicit overrides, and `declarations`, `models`, and `discover` are mutually exclusive. Pre-mapping replay materializes protocol defaults (or five legacy levels without `off`), and `Discover` falls back to `Catalog` only on HTTP `404`/`405`/`501` or non-listing JSON.
- **Cost calculation**: Rates store as micro-USD per 1M tokens and charges as integer micro-USD. One authoritative server calculation computes call cost and cache-read savings via exact integer arithmetic, half-up rounding, `> 200k` input tiering, and optional reasoning rates.

## Trust and isolation boundaries

- **Personal isolation**: Personal Providers record creator `owner`, seal keys in Space secrets, and delete keys on removal or Member departure. Lists and realtime streams deliver them solely to owner; all others receive `not_found`.
- **Deployment execution and debit**: Spaces resolve Deployment Models and credit in-process via Control Plane with no streaming proxy hop, calling upstream with in-memory unsealed keys. Local usage commits before idempotent debit `(space_id, run_id, step, call_kind, attempt)`, reconciling per [Billing](../billing/design.md#settlement-and-reconciliation).
- **Upstream error masking**: Upstream billing, auth, or rate-limit failures MUST surface a generic hosted-service-unavailable error without exposing upstream billing or misreporting Space credit exhaustion.
- **Discovery egress**: Rejects responses > 4 MiB and skips malformed entries. Multi-Space discovery MUST reject redirects and env proxies, deny loopback, and enforce deployment egress policy.
- **Catalog isolation**: Embedded Catalog caches on disk (Local) or memory (Standalone/Cluster), never Record Events. Fetches write atomically with ETag, fall back on corruption, and refresh in background only after expiry.
