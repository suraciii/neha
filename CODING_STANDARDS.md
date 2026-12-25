# Coding standards

This file contains reviewer-only judgment rules. Read it when a change touches a data structure, serialized document, default, enum wire value, or module boundary.

## Data structures and wire models

A review is complete only when it names the authoritative owner, the affected wire behavior, the consumers that depend on it, and the evidence that compatibility is preserved or intentionally changed.

- Identify the domain owner before reviewing an extraction or redesign. Keep one typed model authoritative; an adapter may translate to a wire model without creating a second competing vocabulary.
- Follow the owning specification and domain module before evaluating fields, defaults, enum names, optionality, or nested boundaries.
- Treat Serde attributes as wire behavior. Review `deny_unknown_fields`, `default`, `skip`, renames, custom deserializers, omitted fields, JSON `null`, and version migrations together with their consumers.
- Trace every structural change across the surfaces that consume the type: runtime parameters, CLI sources, presets, state documents, reports, and generated artifacts (`just wire-types`). A compile pass does not prove wire compatibility.
- Prefer a narrow domain module over a line-count split. A child module must own a coherent data boundary and must not duplicate validation, defaults, or serialization rules already owned elsewhere.
- Preserve unknown-field rejection, omitted-field behavior, nullability, numeric precision, enum spelling, and schema-version policy unless the governing specification changes in the same patch. Server-to-client payloads are the deliberate exception: their readers ignore fields a later release adds, while client-to-server command arguments keep strict rejection.
- **Rolling-upgrade wire rules** (beside `crates/neha/src/surface.rs` and [Space](specs/space/README.md)):
  - **Dual-use types**: types shared by client-to-server `CommandCall` inputs (`deny_unknown_fields`) and server-to-client `CommandResultMap` responses (`BotAccess`, `QuestionDecision`, `AppContextEntry`, `Standing*`, `NotificationScope`) must be split into a strict request type and a tolerant response type before adding any new response field.
  - **Closed-enum variants**: gate every new variant of a server-sent closed Rust enum behind a *new* capability that no prior released client advertises — never reuse an existing capability, or older readers will fail to decode it.
  - **Removals and Record changes**: use two-release expand/contract before advancing `MIN_PROTOCOL_VERSION`; Record `EventData` and manifest changes follow database expand/contract so older Spaces never replay newer manifests.
- Use existing round-trip, rejection, migration, and real-consumer tests. Add a permanent test only for a consumer-visible boundary or an uncertain compatibility edge; do not test field copies or serializer wiring in isolation.

## Module boundaries

- When adding or moving a crate or cross-crate boundary, verify that its `domain` / `infra` / `app` assignment is honest, ports stay coarse-grained, and shared `infra` crates own one concrete capability rather than a grab-bag ([eng/architecture.md](eng/architecture.md#three-layer-workspace-architecture)).
- A new module must own a rule that no other module owns. Moving code without moving ownership is not a refactor.
- A public type must express a domain concept. A wrapper that only forwards calls is a shallow layer; remove it or deepen it.
- Keep error messages stable when a specification or caller contract depends on their text; a message change on a contracted error is a behavior change. When only a test matches incidental wording, update the test to assert the typed error or error code instead.
- Before adding or renaming a built-in Bot tool, check the fixed-Kernel boundary in [Bot](specs/bot/README.md) and the naming/prefix-stability tests in `crates/neha-loop/src/tools.rs`. Prefer Skills + CLI or MCP unless a capability needs a built-in Run or Record boundary.
