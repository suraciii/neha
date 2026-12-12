# Group

## Authority

Owned by [messaging](../product.md). Depends on [Messaging](../product.md#messages) for streams, Files, Cards, and roster states, and on [Bot](../../bot/product.md) for who MAY add a Bot.

## Laws

1. Whatever a User or Bot writes in a Group enters the Group's Record.
2. A Bot in a Group acts under the authority of the Acting User whose request it is serving.
3. Group Grants are the sole authority for reading, posting, and managing a Group.

## Creating a Group

A User creates a Group with a name, Users, and up to ten Bots, becoming Group Owner.

- **Roles and publicity**: Ordered `GroupRole` (`Manage` > `Post` > `Read`); Owner holds irrevocable `Manage`, Bots hold `Post` only, and `Everyone` grants Users `Read` or `Post` (making the Group public). Effective role is `max(User Grant, Everyone)` with no deny rule.
- **Grants and Bots**: Owner and `Manage` edit Grants and Users; `Manage` or a Bot's owner MAY add a Bot, and Owner, `Manage`, adder, or Bot's owner MAY remove it. Member changes update Grants atomically and stay independent of global Bot Access.

## Stream, context, and Canvas

- **Stream and Files**: Messages order oldest first; every `Read` User sees full history and Files. Private members MAY leave; public Groups offer Mute instead, and regaining `Read` restores history without old Notifications.
- **Context and Boards**: Bots read and search other Threads in the same Group via read-only tools (as data, stopping immediately if `Read` is revoked). Groups start Board-free; Users or Bots MAY promote a Thread Root onto an active [Board](../../board/product.md).
- **Group Canvas**: One ≤ 64 KiB Markdown document indexed by Search; Bots and `Post`/`Manage` Users edit it while Subagents read only. Writes supply the expected revision, failing stale writes with the current revision and last writer.

## Addressing

Messages address recipients by principal id via the picker.

- **Names and `@all`**: Handwritten `@User` MUST uniquely match a Space User (public) or member (private). `@all` targets explicitly added Group Bots only and is never captured by a member named `@all`.
- **Fallback and User mentions**: Explicit addresses beat Replies; else a Reply to a Bot addresses it. `@User` notifies that User, starts no Run, and blocks `new_threads` and intra-Thread continuation.

## Who answers

A **Group subscription** is a Bot's per-Group setting (`mentions` default, or `new_threads`), edited by `Manage` Users without affecting Chat. `mentions` answers explicit addresses, Replies, or Handoffs; `new_threads` also answers unaddressed new Threads.

| Intra-Thread condition | Target |
| --- | --- |
| Explicit Bot address | Named Bots |
| Else Reply to a Bot | That Bot |
| Else no User addressed and one Bot participated | That Bot |
| Otherwise | No Bot |

- **Replies and Handoffs**: Naming a Bot in prose MUST NOT start a Run. Bots use `handoff_to_bot` (by id or exact Group Bot name); after Handoff the source Run suppresses trailing replies unless steered, and unaddressed silence-permitted Runs MAY end silently.
- **Budget and concurrency**: A Thread allows at most `[limits].max_thread_handoffs` (default 8) consecutive automatic Handoffs since the latest human Message. Each Bot runs serially while different Bots run in parallel; only the Acting User stops an ordinary Group Run ([Board](../../board/product.md#blocked-work) governs Board Runs).

## State, approvals, and lifecycle

- **State and Approvals**: Roster rows follow [Messaging](../product.md#state) with personalized waiting (`Waiting for you` beats another member's wait). `Post`/`Manage` Users answer Questions and once-only Approvals (never lasting rules); `Read` Users see Vault-free Cards without controls.
- **Leave and delete**: Leaving or losing the last Grant stops only that User's Runs and waits; Group Owner cannot leave and is sole deleter. Deletion stops all Runs and waits, revokes access, and preserves the Record unreachably for audit.

## Gaps

- Group Page sharing controls are not yet implemented.
- Promoting a Group Thread Root onto a standalone Board is not yet implemented; Boards currently attach directly to Groups.
