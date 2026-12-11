# Vault

[product.md](product.md) states what a User does with an entry. This page states the boundaries that keep a value out of every context but the action that uses it.

## Authority

Owned by vault. The Vault depends on [Space](../space/design.md#secrets) for the master key that seals a value and for the record that holds an entry's metadata. [Bot](../bot/design.md#credentials) depends on it for the tools that ask for, list, and remove an entry, and [Space](../space/design.md#vault-events) owns the Event kinds.

## Laws

1. A value is sealed under the Space's master key and stored as ciphertext; the record holds an entry's metadata alone.
2. A value reaches a Bot only through an action's environment, under a variable derived from the entry's name.
3. Every result, Card, and interactive app context the Space records is scrubbed of every Vault value, Run token, and MCP credential in scope.
4. A value the Space cannot read is left out of the action's environment and records no use; an MCP call that cannot read one fails before the server is called.
5. An entry's name never changes and is unique among the entries of its User.

## Names and limits

Only the `secret` kind can be created by a Bot's request. A `secret` entry's name derives the variable that carries its value in a shell: upper-case the name and map `-` to `_`. A name is reserved when it is one of the exact names or starts with one of the prefixes.

| Exact names | Prefixes |
| --- | --- |
| `PATH`, `HOME`, `TMPDIR`, `USER`, `SHELL` | `LD_`, `DYLD_`, `GIT_CONFIG_`, `NPM_CONFIG_`, `NEHA_`, `PLUGIN_` |

A reserved name is refused. A `secret` value is at least 1 byte and at most 16 KiB, on one line, with no control character. A User holds at most 1000 Vault entries.

A name derives the environment variable and is how a Bot names an entry. A second request for an existing name is refused unless it asks to replace the entry, and a replacement saves a new value and removes the replaced entry.

A call with an unavailable kind, an invalid name, label, or purpose, a full Vault, or a pending request for the same name is refused and changes nothing, and a refusal is the tool result the Model reads.

## Delivery

A `secret` entry reaches a Bot's actions when the Acting User owns the entry and the entry's `bots` field admits the Bot. That field is `all` or `chosen` with the Bots that MAY use it.

A change of the Bots reaches the next action through the record, and `list_credentials` answers a changed hint. A replaced value is the one the next action carries; the old value is no longer delivered.

The Space puts the value in each action's environment under the derived variable. This covers shell, file, and skill-script actions on a Local Computer and a Hosted Computer.

## Unreadable values

A Vault value the Space cannot read, such as a missing or corrupt stored value, is left out of that action's environment only. The other entries are still delivered, the action runs, and the run continues; no error and no value reaches the Model.

When an unreadable entry was already delivered to the action's Computer, the Space replaces that action's output with a neutral note and keeps its status. The action still runs, the run continues, and no Vault diagnosis reaches the Model. A value the action never received cannot appear in its output, so its result is scrubbed as any other.

An action records `neha.vault.used` for the entries it carried, and an unreadable entry records no use. `list_credentials` answers the same metadata whether or not a value can be read, and returns no value or failure reason.

An MCP call stays strict: when a Vault entry it selects cannot be read, the call fails value-free before the server is called. A recovered action stays strict the same way, so its recorded result never holds an unscrubbable secret.

A credential slot that does not decode is corrupt. An MCP call that selects it MUST fail before any token request, and the value MUST NOT be treated as a static token.

## Scrub

The Space scrubs every recorded result, Card, `ui://` document, error, and `app_context` entry in one pass through one Vault-owned secret set. It covers Vault values, the Run token, MCP credentials, and Provider keys in scope.

An MCP credential covers a static token, an OAuth access token, a refresh token, and a preconfigured client secret. A static token and an OAuth envelope occupy different rows, so a reader that predates the envelope finds no credential instead of sending it.

Each matched span becomes `[redacted]`: the plain value always, and encoded forms when the value is at least 6 bytes. Encoded forms cover standard and URL-safe base64 across all three byte-alignment phases, case-insensitive percent-encoding, and JSON-escaped spellings.

Opaque binary payloads and unredactable encodings are refused before recording. An `app_context` entry that still carries a secret or outgrows its bound after scrubbing is dropped so the User's Message still sends.

## Events

A save, an edit or replacement, a decline, and a removal each write their own kind, and a request, a tool's answer, and a use have theirs. [Space](../space/design.md#vault-events) owns the kinds and their visibility.
