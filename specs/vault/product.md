# Vault

## Authority

Owned by vault; [design.md](design.md) states sealing, delivery, and scrubbing. Depends on [Space](../space/product.md) and [Identity](../identity/product.md); [Bot](../bot/product.md#credentials) owns requests and [Plugin](../plugin/design.md#credentials) owns MCP credentials.

## Laws

1. A secret value never enters a Bot's context: it is written once, read back only as metadata, and scrubbed from every result the Bot reads.
2. A secret value is never read back, not even to its owner; the owner can only replace it.
3. An entry's name, kind, and schema never change; its owner can change its label, hint, non-secret values, and Bots.
4. Only an entry's owner changes it through the Command surface; a Bot MAY remove an entry for the Acting User and changes nothing else.
5. No Event carries a secret value: the Record holds an entry's metadata and non-secret values alone.
6. A one-off credential and its grant end when the asking Run finishes, and no Vault listing shows the entry.
7. An MCP server's credential lives in the Vault and reaches no Bot, Record, or Computer.

## Entries and lifecycle

Every entry has kind `secret`; built-in templates (`secret`, `ssh`, `login`, `database`, public-only `contact`) or a `custom` schema (1–12 flat fields, [design.md](design.md#schema)) define its fields. A schema MAY declare zero secret fields and hold public values alone.

- **Scope & creation**: Bots read non-secret values while secrets reach actions alone ([design.md](design.md#delivery)); unreadable values show `needs attention`. Owners create entries via [settings](../client/product.md#vault), [CLI](../cli/product.md#vault), or [Credential requests](../bot/product.md#credentials) admitting all, chosen, or no Bots (Bot requests admit only the asking Bot; Bot deletion pauses orphaned entries).
- **Replacement**: Partial replacement preserves untouched secrets, clears empty optional fields, cuts over immediately, and repairs `needs attention`. Replacement keeps ID, last use, and Bots (adding requesting Bot if absent); last use updates on secret delivery.
- **Trust & backup**: Secrets are convenience rather than shell isolation ([design.md](design.md#scrub)), and non-secret fields MUST NOT hold secrets. Entries seal under Space's master key ([Space](../space/design.md#storage)).

## Gaps

- Vault entries of kinds other than `secret`, browser fill or HTTP injection, password generation, and password-manager import are not available.
- Saved Vault entries cannot yet require per-use Approval before delivery.
