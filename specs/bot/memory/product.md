# Memory and history

## Authority

Owned by bot; [design.md](design.md) states replay, boundary, and compaction invariants. Depends on [Space](../../space/product.md) and [Approvals](../approvals/product.md#approval-modes).

## Laws

1. Only a User's words MAY start a Guideline; a Bot MUST NOT create, replace, or delete a Guideline on its own.
2. Memory entries apply strictly within their Conversation scope (`owner`, `user`, `group`, or `board`) and MUST NOT leak across scopes.
3. A memory write that exceeds capacity MUST fail atomically without modifying any entry.
4. History lookup MUST stay inside the Run's Conversation and MUST NOT read Messages recorded after the Run started.
5. Neha MUST NOT run per-turn background extraction or offline dreaming; memory changes only through explicit writes, client saves, or a clean Run's pre-compaction Note flush.

## Guidelines and Notes

| Kind / Scope | Role / Applies in | Authority |
| --- | --- | --- |
| Guideline (`rule`) | Standing instruction | User-started; MAY promote a Note |
| Note (`note`) | Data fact | Bot or client; MUST NOT replace a Guideline |
| `owner` / `user` | Owner's or User's Chat | That User reads; that User or owner clears (owner audits blindly) |
| `group` / `board` | That Group or Board | `Read` Users read; author or owner clears |

- **Capacity & safety**: Bots merge or remove own Notes (Group/Board requires `Post`); each `(Bot, scope, scope_id)` caps at 4 KiB Guidelines and 16 KiB Notes. Memory tools refuse private keys and API-key prefixes (client saves do not); tainted Runs review memory writes under Auto review ([Approvals](../approvals/product.md#approval-modes)) and skip silent compaction Notes.

## History lookup

Older Messages summarize out of live context while staying intact in the Record; Bots search and read exact wording and tool outputs unasked. Filtered lookups match Messages in Chat or Group/Board Threads (unfiltered lists recent Messages or Threads), rechecking `Read`, stopping at Run-start sequence, and never reading Vault or another Bot's Memory.

## Gaps

- Board-scoped Memory (`board`) is not yet implemented; only `owner`, `user`, and `group` scopes exist today.
