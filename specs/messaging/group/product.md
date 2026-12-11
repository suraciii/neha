# Group

## Authority

Owned by [messaging](../product.md). A Group depends on [Message](../message/product.md) for its stream, on [Chat](../chat/product.md) for the state it shares with a Chat, and on [Bot](../../bot/product.md) for who can add a Bot.

## Laws

1. Whatever a User or Bot writes in a Group is in the Group's record.
2. A Bot in a Group acts for the User whose request it is working on.
3. Group Grants are the only authority for reading, posting, and managing a Group.

## Creating a Group

A User creates a Group with a name and any number of User and Bot members. The creator becomes its Group Owner. A Group holds at most ten Bots.

A Group uses one `GroupRole` enum: `Read`, `Post`, and `Manage`. The roles include one another: `Manage` includes `Post`, and `Post` includes `Read`.

The Group Owner has implicit `Manage` that no command can revoke. A Bot Grant is always `Post` and cannot be `Manage`. `Everyone` applies only to Users and accepts only `Read` or `Post`.

`Everyone` at `Read` or `Post` makes the Group public.

A User's effective role is the greater of their User Grant and the `Everyone` Grant; a Group has no deny rule.

The Group Owner and Users with `Manage` MAY change Grants and add or remove Users. A User with `Manage` or a Bot's owner MAY add a Bot; the record names who added it.

The Group Owner, a User with `Manage`, the User who added a Bot, or the Bot's owner MAY remove that Bot. Adding or removing a member writes or revokes that principal's Grant in the same transaction.

Group access does not require the acting User to hold the Bot's global Grant. Revoking a User's global Bot Access does not remove a Bot from a Group or end Group work.

## The stream

A Group shows its Messages oldest first. Every User with `Read` or higher reads the same complete record, including Messages from before they received access.

A User with `Post` or `Manage` sends a File with a Message. The Group's Files form one list in record order, and Search finds them by name for Group readers.

A private Group member MAY leave; leaving revokes that User's Grant. A public Group offers no Leave; a User MAY mute it instead.

Losing the last `Read` Grant removes access at once. Regaining access reads the same complete record and receives no old Notifications.

## Group context

A Bot in a Group MAY read the Group's other Threads and search its history through read-only tools bound to that Group.

A Group tool reads the latest record when it runs and never another Group. An answer enters the Bot's context as data, and losing `Read` ends access on the next call.

A Group works without a Board by default. A User or Bot MAY open a standalone [Board](../../board/product.md) or promote a Group Thread Root onto an active Board they can post to. Promotion seeds a new Board Task and Board Thread with a read-only back-reference while leaving the Group under Group Grants.

## Canvas

A Group has one Canvas: a Markdown document of at most 64 KiB for shared goals, specifications, links, and live notes. Every Group reader reads it, and the Group's Bots and Users with `Post` or `Manage` write it.

Every write names the revision it read. A write whose revision is stale is refused with the current revision and last writer, and nothing is overwritten silently.

A Subagent reads the Canvas and never edits it. Search covers its text.

## Addressing

A Message names its recipients by principal id. The client's picker sends resolved ids.

In a public Group, handwritten `@User` resolves against all Users of the Space. In a private Group, it resolves only against current members. A handwritten name MUST be unique within the applicable set.

`@all` names only Bots explicitly added to the Group. It never names Users, and a member named `@all` does not capture the structured address.

An explicit address takes precedence over a Reply. Without an explicit address, a Reply to a Bot's Message addresses that Bot. A Reply to a User's Message or an unaddressed Message supplies no explicit Bot address.

`@User` notifies that User and starts no Run. It also prevents `new_threads` and natural continuation from selecting a Bot.

## Who answers

An addressed Bot answers, and every explicitly added Bot answers `@all`. A **Group subscription** is a Bot's setting for one Group: `mentions`, the default, or `new_threads`.

`mentions` answers an address, a Reply to that Bot, or a Handoff. `new_threads` also answers an unaddressed new top-level Message.

A User with `Manage` sets each Bot's Group subscription for that Group. Chat routing is unchanged.

Within a Thread, routing follows this order:

| Condition | Target |
| --- | --- |
| An explicit Bot address | The named Bots |
| Otherwise, a Reply to a Bot | That Bot |
| Otherwise, no User is addressed and exactly one Bot has participated in the Thread | That Bot |
| Otherwise | No Bot |

In a Group, a Bot's normal final reply posts as an ordinary Message in the current Thread. Writing `@User` in that reply notifies that User; naming another Bot in normal reply text is narrative only and MUST NOT start a Bot Run.

A Bot uses `handoff_to_bot` for a sequential single-owner Handoff to another Bot in the same Group, naming the target by Bot id or exact Group Bot name. For parallel work or multi-stage pipelines with dependencies, a Bot SHOULD create Board Tasks instead of chaining Group Handoffs.

After a successful `handoff_to_bot`, the source Run ends without posting a duplicate trailing Message unless a newer User steer arrives. On an unaddressed Group Message where silence is allowed, a Bot with nothing to contribute ends silently and posts no Message.

The Handoffs under one root request form a chain.

A Thread allows at most `[limits].max_thread_handoffs` consecutive automatic Handoffs, defaulting to 8, since the latest human Message. Reaching the budget refuses the next automatic Handoff, and a human Message resets it.

A Bot works on one request at a time. Each Thread has its own context and work state, and different Bots work in parallel. A Message follows the Bot's steer or queue rule without stopping active Runs.

Only the Acting User MAY stop an ordinary Group Run. Group membership gives no other User that authority; Board Runs follow [Board](../../board/product.md#blocked-work).

## State and approvals

A Group's row in the roster shows the Group's name, its members, the latest Message, and the same states a Chat shows, as [Messaging](../product.md#state) states.

Waiting takes precedence over Working, Working over Unread, and Unread over idle.

Waiting is a Group state, but only the User whose request waits sees "Waiting for you". Other readers see whom the Group waits for and can answer when they have `Post` or `Manage`. A User's own wait takes precedence over another member's earlier wait.

Working means a Bot works in this Group. Unread is counted for the User reading the roster.

An Approval or Question appears where the request was made. Every Group reader sees it; any User with `Post` or `Manage` can answer, and a Read-only User cannot.

An Approval shows the action, its summary, and the cautions the Space records. A sensitive value never appears.

An Allow given in a Group covers one action. A lasting Approval rule is given in a Chat, never in a Group.

A Deny given in a Group rejects that one action. The Run continues without it, and the Acting User's Bot stays in the Group.

## Leaving and end

A private Group member MAY leave at any time. The Group Owner does not leave and MAY delete the Group.

Leaving stops only the leaving User's Runs and waiting requests in that Group. The Group and every other member's work continue.

Removing a User's last Grant stops that User's queued and working Runs and ends their waiting requests. Other members' Runs continue.

A Group ends when its Group Owner deletes it. Its Runs and waiting requests end, and current readers lose access to its record.

Deleting a public Group removes it from every Space User's Roster, including Users who never joined.

Deletion keeps the append-only record and File bytes for audit, but no client can read the deleted Group or its Files.

## Gaps

- Group memory and Group compaction are available; Group Page sharing controls are not implemented yet.
- Promoting a Group Thread Root onto a standalone Board is not yet implemented; Boards currently attach directly to Groups.
