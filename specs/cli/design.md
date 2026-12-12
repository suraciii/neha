# CLI

[product.md](product.md) states what the CLI does for a User or an agent. This document states the transport, credential, send-replay, and run-token boundaries the CLI keeps.

## Authority

Owned by cli. The CLI is a client of the Control Plane HTTP surface and Space Command surface ([Space](../space/design.md)); no topic depends on the CLI for behavior.

## Laws

1. The CLI MUST keep Host Session tokens in its owner-only credential store and authenticate both planes solely via `Authorization: Bearer <token>`, never query parameters or arguments.
2. The CLI MUST route Account, security, and Operator operations to the Control Plane HTTP surface and MUST NOT forward identity commands to the Space Command surface.
3. A Bot shell's Run token MUST be restricted to `neha file get`, `neha chat send --file`, and `neha page save`, with Subagents restricted to `neha file get`.

## Plane boundaries and authentication

- **Bearer auth**: One versioned `HostCredential` in the owner-only store sends `Authorization: Bearer <token>` to `/api/host/*` and the selected Space without browser `/__auth` handoffs. `neha space use` changes selection, while `--target` or `NEHA_TARGET` overrides one command without altering saved state.
- **Plane routing**: Account, passkey, Authenticator, Session, password, device-code, and Operator commands call Control Plane HTTP routes; Space work calls the Space Command surface. Member and Space invitation commands call `/api/space/*` (delegated to Control Plane), while `user_set_role` and `user_transfer` run on the Command surface; protocol version 30 omits identity commands ([Space](../space/design.md)).
- **Shared authorization & secrets**: CLI and browser reach the same Space management commands and routes under identical authorization and consent rules. Vault and SSH secrets arrive only from files, env vars (explicit options winning), or hidden prompts, never arguments or printed output.

## Bot Run token, pairing, and sends

- **Run token lifecycle & scope**: A Bot Run's shell receives `NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, and `NEHA_CHAT` bound to that Run's Bot and Conversation. The token lives only in Space memory, expires with the Run, drops on Space restart, and refuses every command outside the Bot or Subagent allowlist.
- **Local pairing boundary**: `neha computer pair` uses a Local ticket only on the Space's own loopback machine. Non-loopback `--space` origins use the Pairing code flow and MUST NOT receive a Local ticket or Host Session token ([Space](../space/design.md), [Identity](../identity/design.md)).
- **Send replay ownership**: Chat and Group sends return `MessageSendResult` naming queued or resumed Runs, and retries return that same result. The result belongs to the sending Account: another Account MUST NOT replay it, while the sender MAY replay even after losing Group access.
