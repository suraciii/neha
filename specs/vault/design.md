# Vault

[product.md](product.md) states what a User does with an entry. This page states the boundaries that keep secret values out of every context except the action that uses them.

## Authority

Owned by vault. It depends on [Space](../space/design.md#secrets) for the master key and [Space events](../space/design.md#events) for entry Event kinds. [Bot](../bot/design.md#credentials) depends on Vault for credential tools.

## Laws

1. Secret values are sealed under the Space's master key and stored as ciphertext; the Record holds metadata and non-secret values alone.
2. Secret values reach a Bot only through an action's environment under derived variable names; a `multiline` value arrives as a file path.
3. Every result, Card, `ui://` document, error, and `app_context` entry the Space records is scrubbed of every Vault secret, Run token, and MCP credential in scope.
4. An unreadable Vault value is omitted from an action's environment and records no use; an MCP call that cannot read one fails before calling the server.
5. An entry's name is unique per User and derives the variable names of its secret fields.
6. The schema alone decides how stored secret values decode; no stored value's text decides decoding.

## Schema

Every new entry carries a flat JSON Schema (`type: object`, ordered `fields`, and `required`) shared by the Record, Command surface, browser, and CLI.

| Template | Properties (`*` required, `x-secret` secret) |
| --- | --- |
| `secret` | `value`* (`string`, `x-secret`) |
| `ssh` | `host`* (`string`), `port` (`integer`, default `22`), `username`* (`string`), `private_key` (`string`, `multiline`, `x-secret`), `passphrase` (`string`, `x-secret`), `password` (`string`, `x-secret`) |
| `login` | `url`* (`string`, `uri`), `username`* (`string`), `password`* (`string`, `x-secret`) |
| `database` | `engine` (`string`, `enum` `postgres`/`mysql`/`redis`/`mongodb`/`sqlite`), `host`* (`string`), `port` (`integer`), `database` (`string`), `username` (`string`), `password`* (`string`, `x-secret`) |
| `contact` | `contact`* (`string`), `phone` (`string`), `email` (`string`), `address` (`string`) |

- **Property types**: A property carries `type` `string`, `integer`, `number`, or `boolean` (no object, array, or null). Optional keys are `title`, `description`, `format`, `enum`, `default`, and `x-secret`.
- **Metadata bounds**: `title` is 1–80 bytes and `description` is 1–200 bytes, with no control characters. Field keys are 1–32 bytes matching `^[a-z][a-z0-9_]*$`, unique within 1–12 fields.
- **Formats and enums**: Strings MAY use `format` `uri`, `email`, or `multiline`. Non-secret strings MAY declare an `enum` of 2–20 choices (1–64 bytes, no control characters) and a type-matched non-secret `default`.
- **Secret fields**: `x-secret: true` marks a write-only `string`; only a secret `string` MAY be `multiline`. A schema MAY declare no secret field and hold public values alone.
- **Save validation**: Saving supplies every `required` property; a schema with secret fields also carries at least one non-empty secret value. The `ssh` template therefore accepts any combination of key, passphrase, or password.
- **Plaintext encoding**: A schema-shaped entry seals a JSON object mapping field keys to secret strings. An unschematized legacy entry seals one raw string, even if it starts with `{`.

## Names and limits

| Reserved exact names | Reserved prefixes |
| --- | --- |
| `PATH`, `HOME`, `TMPDIR`, `USER`, `SHELL` | `LD_`, `DYLD_`, `GIT_CONFIG_`, `NPM_CONFIG_`, `NEHA_`, `PLUGIN_` |

- **Entry name**: Bot requests create only kind `secret`. Names are 1–64 bytes of lowercase letters, digits, and dashes, starting and ending with a letter or digit.
- **Variable derivation**: Legacy single-value entries map the name to uppercase with `_` for `-`. Schema-shaped entries derive `<NAME>_<FIELD>` per secret property, appending `_FILE` for `multiline`; every derived name checks the reserved table.
- **Value bounds**: Single-line secrets are 1–16 KiB with no control characters; `multiline` secrets are 1–64 KiB allowing line breaks and tabs only. Total secrets per entry MUST NOT exceed 128 KiB.
- **Non-secret and count bounds**: Non-secret strings are at most 512 bytes with no control characters; other types match their JSON type. Each User holds at most 1,000 entries.
- **Request resolution**: Naming an entry the Bot can already use without `replace: true` returns immediately and names `replace: true`. Naming an existing entry the Bot cannot use waits and offers reuse on the Card.
- **In-place replacement**: Replacement keeps the entry's identifier and last use, adds the requesting Bot, and records an in-place update with a persistent grant.
- **Refusals**: Invalid kind, name, label, purpose, or schema, a full Vault, or a duplicate pending request is refused without state changes. The refusal returns as the tool result.

## Delivery

- **Lazy runtime binding**: Before each action, the Space resolves entries owned by the Acting User whose `bots` field (`all`, or `chosen` with 0–64 Bots; empty pauses) admits the Bot. A lazy remote runtime MUST bind and pass post-bind close, drain, grant, and channel secret-file support checks before recording `neha.vault.used`.
- **Run-scoped grants**: A persistent grant adds the Bot to `bots`; a one-Run grant admits the Bot during the asking Run alone. A one-off credential admits only its `ephemeral_run`.
- **Action scope**: Delivery covers `shell`, `run_skill_script`, and `process_start` on Local and Hosted Computers (auditing `neha.vault.used` and refusing `process_start` if redaction values cannot resolve). File tools, `process_read`, `process_write`, and SSH Computers receive no Vault values.
- **Environment injection**: Single-value entries bind their derived variable directly. Schema-shaped entries bind single-line secrets to variables and write `multiline` secrets to `0600` sandbox files removed when the action ends.
- **Public-only entries**: An entry whose schema declares no secret field delivers no environment value and records no use.
- **Order and freshness**: Entries apply in recorded order, so later matching variables override earlier ones. Bot-list changes, edited hints, and replaced secrets take effect on the next action or `list_credentials` call.

## Unreadable values

- **Action degradation**: An unreadable Vault value (missing or corrupt) is omitted from that action's environment while other entries still deliver and the Run continues. Neither error nor value reaches the Model.
- **Post-delivery failure**: If an unreadable entry was already delivered to a Computer, the Space replaces the action's output with a neutral note while keeping its status. Unreceived values scrub normally.
- **Usage and listing**: `neha.vault.used` records only delivered entries. `list_credentials` returns normal metadata whether or not a value is readable, exposing no failure reason.
- **Strict paths**: An MCP call or recovered action that selects an unreadable Vault entry MUST fail value-free before calling the server or recording unscrubbable output.
- **Corrupt MCP slot**: An undecodable MCP credential slot is corrupt. Any MCP call selecting it MUST fail before any token request and MUST NOT treat it as a static token.

## Scrub

- **Single-pass boundary**: The Space scrubs every recorded result, Card, `ui://` document, error, and `app_context` entry against one Vault-owned secret set. It includes secret field values, Run tokens, MCP credentials, and Provider keys, never the wrapping secret JSON object.
- **MCP credential isolation**: Scrubbing covers static tokens, OAuth access and refresh tokens, and preconfigured client secrets. Static tokens and OAuth envelopes occupy distinct storage rows so legacy readers never misread envelopes.
- **Redaction forms**: Every matched span becomes `[redacted]`: plain values always, plus encoded forms for values of at least 6 bytes. Encoded forms cover standard and URL-safe base64 across all three alignments, case-insensitive percent-encoding, and JSON escapes.
- **Multiline keys**: A `multiline` secret registers whole and line by line. Non-PEM-armor lines of at least 6 bytes register individually so truncated keys still redact.
- **Unredactable payloads**: Opaque binary payloads and unredactable encodings are refused before recording. An `app_context` entry retaining a secret or exceeding its bound after scrubbing is dropped so the Message still sends.

## Events

Requests, answers, saves, edits, replacements, declines, removals, reuse grants, and uses each record their own Event kind; [Space](../space/design.md#events) owns the kinds, versions, and visibility.

- **Structured fields**: Request, save, and update Events carry version 2 fields (`template`, `schema`, `defaults`, non-secret `values`, and `ephemeral_run`). Readers declare `vault_structured` to receive them and reuse grants.
- **Reuse and ephemeral cleanup**: Reuse and requested replacements record `neha.vault.request_granted` with request, Run, entry, Bot, and persistence. Finishing an `ephemeral_run` removes its one-off secret values and grant.
