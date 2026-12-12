# CLI

[product.md](product.md) states CLI behavior. This document states its transport, credential, send-replay, and run-token boundaries.

## Authority

Owned by cli. Client of Control Plane HTTP and Space Command surfaces ([Space](../space/design.md)); no topic depends on the CLI.

## Laws

1. The CLI MUST keep Host Session tokens in its owner-only credential store and authenticate both planes solely via `Authorization: Bearer <token>`, never query parameters or arguments.
2. The CLI MUST route Account, security, and Operator operations to the Control Plane HTTP surface and MUST NOT forward identity commands to the Space Command surface.
3. A Bot shell's Run token MUST be restricted to `neha file get`, `neha chat send --file`, and `neha page save`, with Subagents restricted to `neha file get`.

## Plane boundaries and authentication

- **Bearer auth**: One `HostCredential` in the owner-only store sends `Authorization: Bearer <token>` to both planes without `/__auth` handoffs. Per-command overrides MUST NOT alter saved selection.
- **Plane routing**: Account, security, device-code, and Operator commands use Control Plane HTTP; Space work uses the Command surface. Membership and invitation routes delegate to Control Plane, while role changes and transfer run on the Command surface, which omits identity commands ([Space](../space/design.md)).
- **Authorization & secrets**: CLI and browser share Space authorization and consent rules. Secrets arrive solely from hidden prompts, stdin or files, or env vars (explicit options win), never arguments or output.

## Bot Run token, pairing, and sends

- **Run token**: A Bot shell receives a Run token bound to its Bot and Conversation. It lives solely in Space memory, expires with the Run, drops on restart, and enforces the Bot or Subagent allowlist.
- **Local pairing**: Loopback pairing uses a Local ticket only on the Space's own machine. Non-loopback origins MUST use Pairing codes and MUST NOT receive a Local ticket or Host Session token ([Space](../space/design.md), [Identity](../identity/design.md)).
- **Send replay**: Chat and Group send results belong to the sending Account. Another Account MUST NOT replay a result, while the sender MAY replay even after losing Group access.
