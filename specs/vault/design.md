# Vault

[product.md](product.md) states what a User does with an entry. This page states the boundaries that keep a secret value out of every context but the action that uses it.

## Authority

Owned by vault. The Vault depends on [Space](../space/design.md#secrets) for the master key that seals a value and for the record that holds an entry's metadata. [Bot](../bot/design.md#credentials) depends on it for the tools that ask for, list, and remove an entry, and [Space](../space/design.md#vault-events) owns the Event kinds.

## Laws

1. A secret value is sealed under the Space's master key and stored as ciphertext; the record holds an entry's metadata and non-secret values alone.
2. A secret value reaches a Bot only through an action's environment, under a variable derived from its entry's name and schema; a `multiline` value arrives as a file path.
3. Every result, Card, and interactive app context the Space records is scrubbed of every Vault secret value, Run token, and MCP credential in scope.
4. A value the Space cannot read is left out of the action's environment and records no use; an MCP call that cannot read one fails before the server is called.
5. An entry's name never changes and is unique among the entries of its User.
6. Every entry is of kind `secret`, and its template or custom schema is fixed when the entry is created.
7. A one-off credential and its grant end when the Run that asked for them finishes.
8. The schema alone decides how an entry's stored secret values decode; no value's text decides it.

## Schema

A new entry carries a schema: the built-in shape its template names, or the flat JSON Schema a `custom` entry declares. The schema is a JSON object with `type` `object`, an ordered `fields` array, and `required`.

The record, the Command surface, the browser, and the CLI share this schema vocabulary.

A property carries a `type` of `string`, `integer`, `number`, or `boolean`: no object, array, or null. It MAY also carry `title`, `description`, `format`, `enum`, `default`, and `x-secret`.

A `title` is 1 to 80 bytes, a `description` is 1 to 200 bytes, and neither holds a control character.

A string property MAY carry `format` `uri`, `email`, or `multiline`. A non-secret string property MAY carry an `enum` of 2 to 20 choices, each 1 to 64 bytes with no control character, and `default` is a non-secret value matching the property's type.

`x-secret: true` marks a write-only property. Only a `string` property MAY be secret, and only a secret `string` MAY be `multiline`. A schema declares at least one secret property.

A field key is 1 to 32 bytes matching `^[a-z][a-z0-9_]*$` and unique in its schema. A schema declares 1 to 12 fields.

A save supplies every `required` property and at least one non-empty secret value.

| Template | Properties (`*` required, `x-secret` secret) |
| --- | --- |
| `secret` | `value`* (`string`, `x-secret`) |
| `ssh` | `host`* (`string`), `port` (`integer`, default `22`), `username`* (`string`), `private_key` (`string`, `multiline`, `x-secret`), `passphrase` (`string`, `x-secret`), `password` (`string`, `x-secret`) |
| `login` | `url`* (`string`, `uri`), `username`* (`string`), `password`* (`string`, `x-secret`) |
| `database` | `engine` (`string`, `enum` `postgres`/`mysql`/`redis`/`mongodb`/`sqlite`), `host`* (`string`), `port` (`integer`), `database` (`string`), `username` (`string`), `password`* (`string`, `x-secret`) |

One secret property holds a value, so the `ssh` schema saves a key, a passphrase, or a password.

A schema-shaped entry's sealed plaintext is a JSON object of property to secret value. An entry without a schema holds one value string, even when that value starts with `{`.

## Names and limits

Only the `secret` kind can be created by a Bot's request. An entry's name is 1 to 64 bytes of lower-case letters, digits, and dashes, starting and ending with a letter or a digit. A reserved variable name is refused.

| Exact names | Prefixes |
| --- | --- |
| `PATH`, `HOME`, `TMPDIR`, `USER`, `SHELL` | `LD_`, `DYLD_`, `GIT_CONFIG_`, `NPM_CONFIG_`, `NEHA_`, `PLUGIN_` |

A single-value entry, including one written before schemas existed, derives its variable by upper-casing its name and mapping `-` to `_`. A schema-shaped entry derives `<NAME>_<FIELD>` for each secret property and appends `_FILE` for a `multiline` property. Every derived name is checked against the reserved list.

A single-line secret value is 1 to 16 KiB with no control character. A `multiline` secret value is 1 to 64 KiB; it keeps line breaks and tabs and holds no other control character. One entry's secret values total at most 128 KiB.

A non-secret string value is at most 512 bytes and holds no control character. A non-secret value of another type is checked against its JSON type. A User holds at most 1000 entries.

A name derives the environment variable and is how a Bot names an entry. A request that names an entry the Bot MAY use and does not ask to replace answers without waiting and names `replace: true`.

A request that names an existing entry the Bot cannot use waits, and its Card offers that entry for reuse. A replacement keeps the entry's identifier and last use, adds the requesting Bot to its Bots, and records an in-place update and a persistent grant.

A call with an unavailable kind, an invalid name, label, purpose, or schema, a full Vault, or a pending request for the same name is refused and changes nothing, and a refusal is the tool result the Model reads.

## Delivery

A secret value reaches a Bot's actions when the Acting User owns the entry and the entry's `bots` field admits the Bot. That field is `all` or `chosen` with the Bots that MAY use it. A chosen list holds 0 to 64 Bots; an empty list pauses every Bot and keeps the entry.

A persistent Credential grant adds its Bot to that list. A one-Run grant admits the Bot to the asking Run alone and leaves the entry's Bots unchanged. A one-off credential is usable by its Run alone.

The Space puts a single-value entry in the environment of each shell and skill-script action under the variable its name derives. A schema-shaped entry puts each secret property in its own variable: a single-line value in the variable, and a `multiline` value in a file whose path the variable names.

The file lives in the action's sandbox with mode `0600` and is removed when the action ends. Delivery covers shell and skill-script actions on a Local Computer and a Hosted Computer. The file tools receive no Vault value.

Entries reach an action in their recorded order, and a later variable replaces an earlier one of the same name. A change of the Bots reaches the next action through the record, and `list_credentials` answers a changed hint. A replaced value is the one the next action carries; the old value is no longer delivered.

## Unreadable values

A Vault value the Space cannot read, such as a missing or corrupt stored value, is left out of that action's environment only. The other entries are still delivered, the action runs, and the run continues; no error and no value reaches the Model.

When an unreadable entry was already delivered to the action's Computer, the Space replaces that action's output with a neutral note and keeps its status. The action still runs, the run continues, and no Vault diagnosis reaches the Model. A value the action never received cannot appear in its output, so its result is scrubbed as any other.

An action records `neha.vault.used` for the entries it carried, and an unreadable entry records no use. `list_credentials` answers the same metadata whether or not a value can be read, and returns no value or failure reason.

An MCP call stays strict: when a Vault entry it selects cannot be read, the call fails value-free before the server is called. A recovered action stays strict the same way, so its recorded result never holds an unscrubbable secret.

A credential slot that does not decode is corrupt. An MCP call that selects it MUST fail before any token request, and the value MUST NOT be treated as a static token.

## Scrub

The Space scrubs every recorded result, Card, `ui://` document, error, and `app_context` entry in one pass through one Vault-owned secret set. It covers each secret field's value, the Run token, MCP credentials, and Provider keys in scope. It never adds the JSON object that joins an entry's secret fields.

An MCP credential covers a static token, an OAuth access token, a refresh token, and a preconfigured client secret. A static token and an OAuth envelope occupy different rows, so a reader that predates the envelope finds no credential instead of sending it.

Each matched span becomes `[redacted]`: the plain value always, and encoded forms when the value is at least 6 bytes. Encoded forms cover standard and URL-safe base64 across all three byte-alignment phases, case-insensitive percent-encoding, and JSON-escaped spellings.

A `multiline` value is registered whole and line by line. A line of at least 6 bytes is a pattern unless it is a PEM armor line, so a truncated key is still redacted.

Opaque binary payloads and unredactable encodings are refused before recording. An `app_context` entry that still carries a secret or outgrows its bound after scrubbing is dropped so the User's Message still sends.

## Events

A request, its answer, a saved entry, an edit or replacement, a decline, a removal, a reuse grant, and a use each write their own kind. [Space](../space/design.md#vault-events) owns the kinds and their visibility.

The request, save, and update kinds carry version 2 fields: `template`, `schema`, `defaults`, non-secret `values`, and the one-off `ephemeral_run`. A reader names the `vault_structured` capability to read those fields and the reuse grant, and [Space](../space/design.md#vault-events) owns the version rule.

A reuse, and a replacement the request asked for, record `neha.vault.request_granted` with the request, Run, entry, Bot, and whether the grant persists. A one-off entry records its Run in `ephemeral_run`, and the Run that finishes removes its secret values and grant.
