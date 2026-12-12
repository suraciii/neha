# Group

## Authority

Owned by [messaging](../product.md). A Group depends on [Messaging](../product.md#messages) for streams, Files, Cards, and roster states, and on [Bot](../../bot/product.md) for who MAY add a Bot.

## Laws

1. Whatever a User or Bot writes in a Group enters the Group's Record.
2. A Bot in a Group acts under the authority of the Acting User whose request it is serving.
3. Group Grants are the sole authority for reading, posting, and managing a Group.

## Creating a Group

A User creates a Group with a name and any number of User and Bot members up to ten Bots. The creator becomes the Group Owner.

- **Roles**: A Group uses one `GroupRole` enum (`Read`, `Post`, `Manage`), where `Manage` includes `Post` and `Post` includes `Read`.
- **Special principals**: Group Owner holds irrevocable implicit `Manage`, a Bot Grant is always `Post` (never `Manage`), and `Everyone` applies only to Users at `Read` or `Post`.
- **Publicity and effective role**: Setting `Everyone` to `Read` or `Post` makes the Group public. A User's effective role is the greater of their User Grant and `Everyone`, with no deny rule.
- **Managing Grants and Bots**: Group Owner and `Manage` Users change Grants and add or remove Users. `Manage` Users or a Bot's owner MAY add a Bot (recording the adder); Group Owner, `Manage`, the adder, or the Bot's owner MAY remove it.
- **Atomic membership**: Adding or removing a member writes or revokes that principal's Grant in the same transaction.
- **Bot Access independence**: Group access requires no global Bot Grant. Revoking a User's global Bot Access neither removes a Bot from a Group nor ends Group work.

## The stream

A Group orders Messages oldest first, and every User with `Read` or higher sees the complete Record, including Messages written before access was granted.

- **Files**: Users with `Post` or `Manage` send Files with Messages. Group Files list in record order and are searchable by name for Group readers.
- **Leaving and access changes**: Private Group members MAY leave (revoking their Grant); public Groups offer Mute instead of Leave. Losing the last `Read` Grant ends access immediately; regaining access shows full history with no old Notifications.

## Group context

A Bot in a Group MAY read other Threads and search that Group's history through Group-bound read-only tools. Tools read the latest Record, never another Group, enter context as data, and stop immediately if the Bot loses `Read`.

A Group works without a Board by default. A User or Bot MAY open a standalone [Board](../../board/product.md) or promote a Group Thread Root onto an active Board they MAY post to. Promotion seeds a Board Task with a read-only back-reference while leaving the Group under Group Grants.

## Canvas

A Group owns one Canvas: a Markdown document of at most 64 KiB for shared goals, specifications, links, and live notes. Every reader reads it, Group Bots and `Post` or `Manage` Users edit it, Subagents read only, and Search indexes its text.

Every write supplies the revision it read. A stale revision is refused with the current revision and last writer so no edit overwrites newer text silently.

## Addressing

Messages address recipients by principal id, resolved by the client picker.

- **Handwritten names**: `@User` resolves against all Space Users in public Groups and current members in private Groups. The name MUST be unique within that set.
- **All Bots**: `@all` targets only Bots explicitly added to the Group and never Users. A member named `@all` never captures the structured address.
- **Reply fallback and User mentions**: Explicit addresses take precedence over Replies; otherwise a Reply to a Bot addresses that Bot. `@User` notifies that User, starts no Run, and blocks `new_threads` and natural continuation from selecting a Bot.

## Who answers

An addressed Bot answers, and every explicitly added Bot answers `@all`. A **Group subscription** is a Bot's per-Group setting (`mentions` by default, or `new_threads`), set by any `Manage` User without affecting Chat routing.

- **Subscription modes**: `mentions` answers explicit addresses, Replies to that Bot, or Handoffs. `new_threads` also answers unaddressed new top-level Messages.

| Intra-Thread condition | Target |
| --- | --- |
| Explicit Bot address | The named Bots |
| Otherwise, Reply to a Bot | That Bot |
| Otherwise, no User addressed and exactly one Bot participated in the Thread | That Bot |
| Otherwise | No Bot |

- **Normal Bot replies**: A Bot's final reply posts as a normal Thread Message; `@User` notifies that User, while naming another Bot in prose MUST NOT start a Bot Run.
- **Handoffs**: A Bot uses `handoff_to_bot` for sequential single-owner Handoffs within the same Group by Bot id or exact Group Bot name. Parallel work or dependency pipelines SHOULD use Board Tasks instead.
- **Post-handoff and optional silence**: After a successful `handoff_to_bot`, the source Run ends without a duplicate trailing Message unless a newer User steer arrives. On an unaddressed Message permitting silence, a Bot with nothing to contribute ends silently.
- **Automatic relay budget**: A Thread allows at most `[limits].max_thread_handoffs` (default 8) consecutive automatic Handoffs since the latest human Message. Reaching the budget refuses the next automatic Handoff until a human Message resets it.
- **Concurrency and stopping**: Each Bot runs one request at a time, Threads isolate context and state, different Bots run in parallel, and Messages steer or queue without stopping active Runs. Only the Acting User MAY stop an ordinary Group Run; Board Runs follow [Board](../../board/product.md#blocked-work).

## State and approvals

A Group's roster row shows its name, members, latest Message, and the states defined in [Messaging](../product.md#state), with Waiting over Working over Unread over idle.

- **Personalized waiting**: Only the User whose request waits sees `Waiting for you`, and a User's own wait takes precedence over another member's earlier wait. Other readers see whom the Group waits for and MAY answer with `Post` or `Manage`.
- **Working and Unread**: Working means a Bot works in the Group; Unread is tracked per reading User.
- **Approvals and Questions**: Cards appear where requested and are visible to all readers without sensitive values. Any `Post` or `Manage` User MAY answer, while `Read` Users cannot.
- **Group Approval outcomes**: Group Allow covers one Action only (lasting Approval rules are created only in Chat). Deny rejects that Action and continues the Run without removing the Bot.

## Leaving and end

- **Leaving and Grant removal**: Private Group members MAY leave at any time, stopping only their own Runs and waiting requests; Group Owner cannot leave. Removing a User's last Grant likewise stops only that User's queued and working Runs and waits.
- **Deletion**: Only the Group Owner MAY delete a Group, ending all Runs and waits and revoking reader access. Deleting a public Group removes it from every Space User's roster, while preserving the append-only Record and File bytes unreachably for audit.

## Gaps

- Group Page sharing controls are not yet implemented.
- Promoting a Group Thread Root onto a standalone Board is not yet implemented; Boards currently attach directly to Groups.
