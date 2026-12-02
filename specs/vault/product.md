# Vault

The Vault is where a User keeps the passwords and keys a Bot uses without seeing them. This page states what a User does with an entry; [design.md](design.md) states how a value is sealed, delivered, and scrubbed.

## Authority

Owned by vault. The Vault depends on [Space](../space/product.md) for the record that holds its entries and the master key that seals them, and on [Identity](../identity/product.md) for the owner's Account. Each entry owns the Grants that name which Bots MAY use it.

[Bot](../bot/product.md#credentials) states when a Bot asks for an entry, and [Plugin](../plugin/design.md#credentials) states the MCP server credentials the Vault also holds.

## Laws

1. A value never enters a Bot's context: it is written once, read back only as metadata, and scrubbed from every result the Bot reads.
2. A value is never read back, not to its owner; the owner can only replace it.
3. An entry's name never changes; its owner can change its label, its hint, and the Bots that MAY use it.
4. Only an entry's owner changes its label, hint, Bots, or value, through the Command surface; a Bot MAY remove an entry for the Acting User and changes nothing else.
5. No Event carries a value: the record holds an entry's metadata alone.
6. An MCP server's credential lives in the Vault and reaches no Bot, record, or Computer.

## Entries

An entry has a kind, an owner, a name, a label, a hint on when to use it, and the Bots that MAY use it. The `secret` kind is the one a Bot uses; an MCP server's credential is held the same way and follows [Plugin](../plugin/design.md#credentials).

An entry a Bot's request creates can be used only by the Bot that asked. An entry the owner creates from the CLI can be used by every Bot acting for them.

The owner lists entries as metadata alone: label, kind, hint, the Bots that MAY use them, and the last use. A value is never shown, and an entry whose value cannot be read says so while its other fields still show.

## Creating an entry

A User saves a `secret` entry with a name, a label, and a hint; [Client](../client/product.md#vault) and [CLI](../cli/product.md#vault) state how the value is entered and that it is never shown.

A Bot creates an entry only through a Credential request that the Acting User answers; [Bot](../bot/product.md#credentials) states the request.

## Changing and removing an entry

The owner edits an entry's label, hint, and Bots, replaces its value, or removes the entry; its name and kind stay. The last use updates itself whenever an action carries the value, and a removal drops it.

After a replacement the next action carries only the new value; the old value is no longer delivered.

## Using a value

A secret is a convenience for a Bot, not a boundary against it: the Bot's shell can use the value, and redaction keeps it out of the Bot's context only. A User saves only values they would let that Bot use unattended.

## Backup

Entries are sealed under the Space's master key. [Space](../space/design.md#storage) states the backup and the key a restore on another machine needs.
