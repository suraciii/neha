# Vault

The Vault is where a User keeps the credentials a Bot uses without seeing their secret values: API keys, SSH access, logins, database accounts, and custom schemas. This page states what a User does with an entry; [design.md](design.md) states how a value is sealed, delivered, and scrubbed.

## Authority

Owned by vault. The Vault depends on [Space](../space/product.md) for the record that holds its entries and the master key that seals them, and on [Identity](../identity/product.md) for the owner's Account. Each entry owns the Credential grants that name which Bots MAY use it and for how long.

[Bot](../bot/product.md#credentials) states when a Bot asks for an entry, and [Plugin](../plugin/design.md#credentials) states the MCP server credentials the Vault also holds.

## Laws

1. A secret value never enters a Bot's context: it is written once, read back only as metadata, and scrubbed from every result the Bot reads.
2. A secret value is never read back, not to its owner; the owner can only replace it.
3. An entry's name, kind, and schema never change; its owner can change its label, hint, non-secret values, and Bots.
4. Only an entry's owner changes it, through the Command surface; a Bot MAY remove an entry for the Acting User and changes nothing else.
5. No Event carries a secret value: the record holds an entry's metadata and non-secret values alone.
6. A one-off credential and its grant end when the Run that asked for them finishes, and no Vault listing shows the entry.
7. An MCP server's credential lives in the Vault and reaches no Bot, record, or Computer.

## Entries

An entry has an owner, a name, a kind, a template or custom schema, a label, a hint, the non-secret values its schema declares, and the Bots that MAY use it. Every entry is of kind `secret`; its template or custom schema decides its fields.

A Bot MAY read an entry's non-secret values and never a secret value. A secret value reaches a Bot's action alone, and [design.md](design.md#delivery) states how.

The owner lists entries as metadata alone: label, template, hint, non-secret summary, Bots, and last use. A secret value is never shown, and an entry whose stored value cannot be read says so while its other fields still show.

An entry a Bot's request creates can be used only by the Bot that asked. An entry the owner creates MAY name every Bot, one or more chosen Bots, or no Bot; an entry that names no Bot is paused, not removed.

The owner reuses one entry to answer another Bot's request. A persistent grant adds that Bot to the entry's Bots, and a one-Run grant admits it only while that Run works.

Deleting a Bot removes it from every entry that named it, and an entry left with no Bot is paused.

## Creating an entry

A User MAY save an entry from the Credential request Card, in the [Vault workspace](../client/product.md#vault), or from the [CLI](../cli/product.md#vault). A new entry names a template: `secret`, `ssh`, `login`, `database`, or `custom`; a custom entry declares its own fields, which [design.md](design.md#schema) bounds.

The `secret` template holds one API key or token, `ssh` holds an SSH host and one secret, `login` holds a site's account, and `database` holds a database account.

A User creating an entry names the Bots that MAY use it: every Bot, one or more chosen Bots, or no Bot. [Client](../client/product.md#vault) states the workspace's creation form, [the Chat's Card](../client/product.md#a-chat) states its fields and save switch, and [CLI](../cli/product.md#vault) states the command's inputs.

A request MAY start the Card with the non-secret values it names, such as a host or a username.

A User MAY answer the request with an entry they already hold instead of filling a new one; that grant lasts for one Run or until revoked. The Card states that choice.

A User MAY save the entry for that Run alone. The Vault lists no one-off credential, and its value and grant end with the Run.

A decline creates no entry and changes none; the Bot receives a refusal and the Run continues. [Bot](../bot/product.md#credentials) states the request and the refusal.

A Bot creates an entry only through a Credential request that the Acting User answers.

## Changing and removing an entry

The owner edits an entry's label, hint, non-secret values, and Bots, replaces its secret fields, or removes it; its name, kind, and schema stay. A replacement MAY cover one secret field and keep the stored values of the others, and an empty optional field clears it.

After a replacement the next action carries only the new secret values; every replaced value is no longer delivered.

A replacement keeps the entry's identifier, its last use, and its Bots, and adds the requesting Bot when absent. A reuse keeps the entry's identifier and last use.

The last use updates itself whenever an action carries a secret value, and a removal drops it.

Replacing a value repairs an entry marked `needs attention`; every other field still shows while a value cannot be read.

## Using a value

A secret is a convenience for a Bot, not a boundary against it: the Bot's shell can use the value, and redaction keeps it out of the Bot's context only. A User saves only values they would let that Bot use unattended.

A non-secret value is not hidden from the Bot, so it holds no password, token, or private key. [design.md](design.md#scrub) states what the Space redacts from what the Bot reads.

## Backup

Entries are sealed under the Space's master key. [Space](../space/design.md#storage) states the backup and the key a restore on another machine needs.
