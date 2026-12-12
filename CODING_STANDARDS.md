# Coding standards

This file contains reviewer-only judgment rules. Read it when a change touches a data structure, serialized document, default, enum wire value, or module boundary.

## Data structures and wire models

A review is complete only when it names the authoritative owner, the affected wire behavior, the consumers that depend on it, and the evidence that compatibility is preserved or intentionally changed.

- Identify the domain owner before reviewing an extraction or redesign. Keep one typed model authoritative. An adapter may translate to a wire model, but it must not create a second competing vocabulary.
- Follow the owning specification and design document before evaluating fields, defaults, enum names, optionality, or nested boundaries.
- Treat Serde attributes as wire behavior. Review `deny_unknown_fields`, `default`, `skip`, renames, custom deserializers, omitted fields, JSON `null`, and version migrations together with their consumers.
- Trace every structural change across the surfaces that consume the type: runtime parameters, CLI sources, presets, state documents, reports, and generated artifacts. A compile pass does not prove wire compatibility.
- Prefer a narrow domain module over a line-count split. A child module must own a coherent data boundary and must not duplicate validation, defaults, or serialization rules already owned elsewhere.
- Preserve unknown-field rejection, omitted-field behavior, nullability, numeric precision, enum spelling, and schema-version policy unless the governing specification changes in the same patch. Server-to-client payloads are the deliberate exception: their readers ignore fields a later release adds, as [Protocol evolution](#protocol-evolution) states; client-to-server command arguments keep strict rejection.
- Use existing round-trip, rejection, migration, and real-consumer tests. Add a permanent test only for a consumer-visible boundary or an uncertain compatibility edge; do not test field copies or serializer wiring in isolation.

### Protocol evolution

The Command surface negotiates a protocol window so a rolling upgrade need not ask a client to reload.

- Add a server-to-client optional field or a client-to-server command without bumping `PROTOCOL_VERSION`. A reader ignores fields it does not know, so a release may widen a payload without negotiation.
- Dual-use types shared by client-to-server `CommandCall` inputs and server-to-client `CommandResultMap` responses (e.g., `BotAccess`, `QuestionDecision`, `AppContextEntry`, `StandingDaily`, `StandingWeekly`, `StandingMonthly`, `StandingSchedule`, `StandingWatch`, `NotificationScope`) keep strict unknown-field rejection for input validation; before adding any new field to their server response, split the type into a strict request type and a tolerant response type first.
- A Space accepts `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION` and answers `hello` in the caller's version: `ServerFrame::Hello.version` echoes the version the caller sent.
- `MIN_PROTOCOL_VERSION` is the oldest reader that decodes everything this build sends. Version 30 added the closed `SshAction` approval reason a 29 reader cannot decode, so this release accepts only `30..=30`; a later release widens the window once the previous reader is proven to read its payloads.
- Gate a new variant of a closed Rust enum the Space sends (e.g., `ServerFrame`, `ErrorCode`, `EventKind`, `DispatchTarget`, `HostFrame`, or response-embedded enums such as `ApprovalMode`, `ApprovalReason`, `UsageCallKind`, `RunStatus`, `StandingOutcome`) behind a new capability that no prior released client advertises — never reuse an existing capability for a new variant: a reader that did not declare that capability cannot decode an unknown variant, so it must not receive one.
- Remove a field or change its meaning by expanding first: keep the old form for one release, then remove it and advance `MIN_PROTOCOL_VERSION`. A client-to-server command follows the same two-version expand/contract.
- Record `EventData` and `HOT_STATE_MANIFEST_VERSION` changes follow the database expand/contract flow. An older Space must not replay a newer manifest or downgrade a stored event.

## Module boundaries

- A new module must own a rule that no other module owns. Moving code without moving ownership is not a refactor.
- A public type must express a domain concept. A wrapper that only forwards calls is a shallow layer; remove it or deepen it.
- Keep error messages stable when callers or tests match them. A message change is a behavior change.
- Before adding or renaming a built-in Bot tool, check the placement, naming, consolidation, and prefix-stability rules in [Bot design](specs/bot/design.md#built-in-tools). Prefer Skills + CLI or MCP unless a capability needs a built-in Run or Record boundary.
