# Vault

The Vault stores what a Bot needs to act: API keys, SSH access, logins, database accounts, contact details, and custom schemas. This page states what a User does with an entry; [design.md](design.md) states how secret values are sealed, delivered, and scrubbed.

## Authority

Owned by vault. It depends on [Space](../space/product.md) for the Record and master key, and on [Identity](../identity/product.md) for the owner's Account. Each entry owns its Credential grants; [Bot](../bot/product.md#credentials) owns requests, and [Plugin](../plugin/design.md#credentials) owns MCP server credentials.

## Laws

1. A secret value never enters a Bot's context: it is written once, read back only as metadata, and scrubbed from every result the Bot reads.
2. A secret value is never read back, not even to its owner; the owner can only replace it.
3. An entry's name, kind, and schema never change; its owner can change its label, hint, non-secret values, and Bots.
4. Only an entry's owner changes it through the Command surface; a Bot MAY remove an entry for the Acting User and changes nothing else.
5. No Event carries a secret value: the Record holds an entry's metadata and non-secret values alone.
6. A one-off credential and its grant end when the asking Run finishes, and no Vault listing shows the entry.
7. An MCP server's credential lives in the Vault and reaches no Bot, Record, or Computer.

## Entries

Every entry has kind `secret`; its template or custom schema decides its fields.

- **Schema**: A schema names 1–12 fields and MAY declare no secret field; an entry without one holds public values alone.
- **Entry fields**: Each entry records an owner, name, kind, template or custom schema, label, hint, declared non-secret values, and permitted Bots.
- **Bot visibility**: A Bot MAY read an entry's non-secret values and never a secret value. Secret values reach a Bot's action alone, as [design.md](design.md#delivery) states.
- **Metadata listing**: The owner lists label, template, hint, non-secret summary, Bots, and last use without any secret value. An unreadable stored value shows an attention marker while keeping other fields visible.
- **Bot scope**: A Bot-requested entry admits only the asking Bot. An owner-created entry admits every Bot, chosen Bots, or no Bot; admitting no Bot pauses the entry without removing it.
- **Reuse grants**: The owner MAY reuse an existing entry to answer another Bot's request. A persistent grant adds that Bot to the entry's Bots, while a one-Run grant admits it only during that Run.
- **Bot deletion**: Deleting a Bot removes it from every entry that named it. An entry left with no Bot becomes paused.

## Creating an entry

A User creates an entry from a Credential request Card, personal [Vault settings](../client/product.md#vault), or the [CLI](../cli/product.md#vault).

| Template | Purpose |
| --- | --- |
| `secret` | Single API key or token |
| `ssh` | SSH host, account, and key, passphrase, or password |
| `login` | Site URL, username, and password |
| `database` | Database engine, endpoint, account, and password |
| `contact` | Contact name, phone, email, and address; every field is public |
| `custom` | User- or Bot-declared flat fields bounded by [design.md](design.md#schema) |

- **Contact entries**: A contact entry holds a person or place and how to reach them; it has no secret value.
- **Creation surfaces**: The owner chooses every Bot, specific Bots, or no Bot on creation. [Client](../client/product.md#vault), [Chat Cards](../client/product.md#a-chat), and [CLI](../cli/product.md#vault) specify each input surface.
- **Pre-filled defaults**: A Credential request MAY pre-populate non-secret values such as a host or username on the Card.
- **Answering with reuse**: A User MAY answer a Credential request with an existing entry for one Run or until revoked. The Card states that choice explicitly.
- **One-off save**: A User MAY save an entry for the asking Run alone. No Vault listing shows it, and its value and grant end when that Run finishes.
- **Decline**: Declining a request creates no entry and changes none; the Bot receives a refusal and continues. [Bot](../bot/product.md#credentials) states the request and refusal contract.
- **Bot creation boundary**: A Bot creates an entry only through a Credential request answered by the Acting User.

## Changing and removing an entry

- **Editable metadata**: The owner edits an entry's label, hint, non-secret values, and Bots, replaces its secret fields, or removes it. Its name, kind, and schema stay fixed.
- **Partial secret replacement**: Replacing secrets MAY update one secret field while preserving other stored secret values. Submitting an empty optional field clears that field.
- **Immediate cutover**: After replacement, the next action carries only the new secret values. Replaced values are no longer delivered.
- **Preserved identity**: Replacement keeps the entry's identifier, last use, and Bots, and adds the requesting Bot when absent. Reuse keeps the entry's identifier and last use.
- **Last use and removal**: Last use updates whenever an action carries a secret value, and removal drops the entry.
- **Repair**: Replacing a secret value repairs an entry marked `needs attention`. Other fields remain visible while the value cannot be read.

## Using a value

- **Trust boundary**: A secret is a convenience for a Bot, not isolation from its shell; redaction keeps it out of Bot context only. A User saves only values acceptable for that Bot's unattended use.
- **Non-secret fields**: Non-secret values are visible to Bots and MUST NOT hold passwords, tokens, or private keys. [design.md](design.md#scrub) states what the Space redacts from Bot-readable output.

## Backup

Entries are sealed under the Space's master key. [Space](../space/design.md#storage) states backup format and the key required to restore on another machine.

## Gaps

- Vault entries of kinds other than `secret`, browser fill or HTTP injection, password generation, and password-manager import are not available.
- Saved Vault entries cannot yet require per-use Approval before delivery.
