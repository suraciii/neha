# Vault

[product.md](product.md) states observable behavior. This page states schema, limit, delivery, and scrubbing boundaries.

## Authority

Owned by vault. Depends on [Space](../space/design.md#secrets) and [Space events](../space/design.md#events); [Bot](../bot/design.md#credentials) depends on Vault for credential tools.

## Laws

1. Secret values are sealed under the Space's master key and stored as ciphertext; the Record holds metadata and non-secret values alone.
2. Secret values reach a Bot only through an action's environment under derived variable names; a `multiline` value arrives as a file path.
3. Every result, Card, `ui://` document, error, and `app_context` entry the Space records is scrubbed of every Vault secret, Run token, and MCP credential in scope.
4. An unreadable Vault value is omitted from an action's environment and records no use; an MCP call that cannot read one fails before calling the server.
5. An entry's name is unique per User and derives the variable names of its secret fields.
6. The schema alone decides how stored secret values decode; no stored value's text decides decoding.

## Schema

Structured entries carry a flat JSON Schema (`type: object`, ordered `fields`, `required`) shared across Record, Command surface, browser, and CLI.

- **Types & bounds**: Fields use `string`, `integer`, `number`, or `boolean` across 1–12 unique `^[a-z][a-z0-9_]*$` keys (1–32 B), `title` (1–80 B), `description` (1–200 B). Strings MAY declare `uri`, `email`, or `multiline`; non-secret strings MAY declare `enum` (2–20 choices, 1–64 B) and `default`.
- **Secret & public-only**: `x-secret: true` marks a write-only `string`, and only secret strings MAY be `multiline`. A schema MAY declare zero secret fields (such as `contact` or public-only custom schemas) and hold public values alone.
- **Validation & decoding**: Saving supplies all `required` fields plus ≥ 1 non-empty secret when secrets exist. Schema entries seal a field-to-secret JSON map; legacy unschematized entries seal one raw string even starting with `{`.

## Names and limits

- **Naming**: Bot requests create kind `secret` with 1–64 B lowercase alphanumeric-and-dash names starting and ending with a letter or digit. Legacy entries uppercase names (`_` for `-`); schema entries derive `<NAME>_<FIELD>` (`_FILE` for `multiline`) without collisions.
- **Reserved variables**: Derived variables MUST NOT match `PATH`, `HOME`, `TMPDIR`, `USER`, `SHELL`, or prefixes `LD_`, `DYLD_`, `GIT_CONFIG_`, `NPM_CONFIG_`, `NEHA_`, `PLUGIN_`.
- **Caps & requests**: Limits are 1–16 KiB single-line, 1–64 KiB `multiline`, 128 KiB per entry, 512 B non-secret string, and 1,000 entries per User. Usable requests without `replace: true` return immediately, unusable wait for reuse, replacements keep ID/last use, and invalid or full requests refuse atomically.

## Delivery

- **Resolution**: Space resolves Acting-User entries admitted by `bots` (`all` or 0–64 chosen; empty pauses), one-Run grant, or `ephemeral_run`. Lazy remote runtimes MUST pass post-bind close, drain, grant, and secret-file checks before recording use.
- **Action boundary**: Delivery covers shell, Skill script, and process start on Local and Hosted Computers (refusing start if redaction values fail); file tools, process read/write, and SSH receive none. `multiline` writes `0600` files removed on end; public-only entries deliver nothing and record no use.
- **Order & failures**: Later entries override earlier variables, and edits cut over on the next action. Delivered unreadable values replace output with a neutral note; MCP calls, recovered actions, and corrupt MCP slots MUST fail value-free before network calls.

## Scrub

- **Boundary & isolation**: Space scrubs every recorded surface against one Vault-owned secret set (secret fields, Run tokens, MCP credentials, Provider keys; never wrapping JSON). Static tokens and OAuth envelopes occupy separate rows so legacy readers never misread envelopes.
- **Redaction**: Plain values always scrub to `[redacted]`; secrets and non-PEM-armor multiline lines ≥ 6 B also scrub 3-phase standard/URL-safe base64, case-insensitive percent-encoded, and JSON-escaped forms. Opaque or unredactable payloads refuse before recording.
- **Cleanup**: Tainted or oversized `app_context` entries drop so Messages still send, and finishing an `ephemeral_run` deletes its one-off values and grant.
