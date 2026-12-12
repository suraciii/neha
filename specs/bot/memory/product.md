# Memory and history

A Bot keeps lasting instructions and cross-conversation facts in scoped Memory entries as a small cache over the immutable Record while full wording stays searchable in History. This page states user-visible memory and history rules; [design.md](design.md) states replay, boundary, and compaction invariants.

## Authority

Owned by bot. Depends on [Space](../../space/product.md) for the Record and [Approvals](../approvals/product.md#approval-modes) for tainted Auto review of memory writes.

## Laws

1. Only a User's words MAY start a Guideline; a Bot MUST NOT create, replace, or delete a Guideline on its own.
2. Memory entries apply strictly within their Conversation scope (`owner`, `user`, `group`, or `board`) and MUST NOT leak across scopes.
3. A memory write that exceeds capacity MUST fail atomically without modifying any entry.
4. History lookup MUST stay inside the Run's Conversation and MUST NOT read Messages recorded after the Run started.
5. Neha MUST NOT run per-turn background extraction or offline dreaming; memory changes only through explicit writes, client saves, or a clean Run's pre-compaction Note flush.

## Guidelines and Notes

| Kind | Role | Who starts it |
| --- | --- | --- |
| Guideline (`rule`) | Lasting instruction; MAY replace a Note to promote it | A User's words, never the Bot alone |
| Note (`note`) | Fact kept as data; MUST NOT replace or remove a Guideline | The Bot acting for a User, or a client save |

| Scope | Applies in | Who reads it | Who clears it |
| --- | --- | --- | --- |
| `owner` | Owner's Chat | Owner | Owner |
| `user` | One other User's Chat | That User | That User and owner |
| `group` | The Group where learned | Every User with Group `Read` | Author and owner |
| `board` | The Board where learned | Every User with Board `Read` | Author and owner |

- **User & owner control**: Users MAY ask a Bot to remember, list, or delete entries for that Conversation, reading and clearing their own entries (including Notes written for them). Owners audit scope, author, and source across all entries without reading another User's entry text.
- **Bot Notes & capacity**: Bots merge or remove their own Notes, including prior Group or Board Notes when Acting User holds `Post`. Each `(Bot, scope, scope_id)` caps at 4 KiB Guidelines and 16 KiB Notes (UTF-8); replacements commit atomically, and over-limit writes fail unchanged reporting full memory.
- **Secret refusal & templates**: The memory tool refuses private-key blocks and high-confidence API-key prefixes, directing the Bot to the Vault; client saves are not refused. Memory has no on/off switch, and templates copy only instructions and active `owner` Guidelines (no `note`, `user`, `group`, or `board` entries).
- **Approval & anti-poisoning**: Ask and Allow rules never target memory; clean writes run unprompted, while tainted Runs review memory writes under active Auto review ([Approvals](../approvals/product.md#approval-modes)). A Run that read external tool output or a tainted Subagent delivery writes no silent compaction Notes.

## History lookup

Older Messages summarize out of live context while staying intact in the Record. Bots MAY search and read exact earlier wording and recorded tool outputs without Approval.

| Lookup | In a Group or Board | In a Chat |
| --- | --- | --- |
| With search words, Thread, or author | Matching Messages from that Thread or any Thread | Matching Messages of that Chat |
| With no filter | Group's or Board's recent Threads by activity | Chat's recent Messages |

- **Scope & consistency**: Never reads other Conversations, the Vault, or another Bot's Memory; Group and Board calls recheck Acting User `Read` and fail closed if removed. Reads stop at Run-start sequence, record answers for replay, and leave User Search ([Messaging](../../messaging/product.md)) and [the CLI](../../cli/product.md) unchanged.

## Gaps

- Board-scoped Memory (`board`) is not yet implemented; only `owner`, `user`, and `group` scopes exist today.
