# Group

## Authority

Owned by [messaging](../product.md). A Group depends on [Message](../message/product.md) for its stream, on [Chat](../chat/product.md) for the state it shares with a Chat, and on [Bot](../../bot/product.md) for who can add a Bot.

## Laws

1. Whatever a member says in a Group is in the Group's record.
2. A Bot in a Group acts for the User whose request it is working on.
3. Every User member of a Group is allowed to use every Bot member of that Group.

## Creating a Group

A User creates a Group with a name and any number of User and Bot members. The creator becomes its Group Owner. A Group holds at most ten Bots.

The Group Owner adds and removes User members. A member adds a Bot only when every User member is allowed to use it, and the record names who added it.

The Group Owner, the User who added a Bot, and the Bot's owner MAY remove that Bot. The Bot's owner MAY always remove its Bot.

Adding a User or Bot is refused when the Group would contain a User who is not allowed to use one of its Bots. The refusal names the missing access.

When a User loses access to a Bot, that Bot leaves every Group containing that User. The User stays in those Groups, and their history stays.

## The stream

A Group shows its Messages oldest first. Every current member reads the same complete record, including Messages from before that member joined.

A member sends a File in the Group with a Message. The Group's Files form one list in record order, and Search finds them by name only for current members.

A member leaves or is removed from a Group loses access to its record at once. A member who joins again reads the same complete record and receives no old Notifications.

## Addressing

A Message names its recipients by member id. The client's picker sends resolved ids; a handwritten `@Name` resolves only when exactly one current member has that name.

An ambiguous handwritten name stays text. `@all` names every Bot, unless a member has that name, in which case the alias names that member. The picker can still choose every Bot explicitly.

An explicit address takes precedence over a Reply. Without an explicit address, a Reply to a Bot's Message addresses that Bot. A Reply to a User's Message or an unaddressed Message names no Bot.

`@User` notifies that User and starts no Run. It also prevents an unaddressed Message from starting a Bot that listens to all Messages.

## Who answers

An addressed Bot answers. Every Bot answers an `@all`. A Bot set to `all` also receives unaddressed Messages and MAY answer them or end without a Message.

A Bot set to `mentions` answers only an address or a Bot's request. Several Bots can answer one Message, and their answers land in the order they arrive.

The Bot's owner sets its Group response mode to `mentions` or `all`; `mentions` is the default. The setting applies to every Group and leaves Chat behavior unchanged.

A Bot's handoff to another Bot is a Message in the Group that addresses that Bot, and the addressed Bot acts on it.

A Bot sends an ordinary Message to another Bot member through its run token's Message endpoint. The Space writes the Bot Message addressed to that Bot and queues its Run for the same acting User. The source Run is not stopped; the send result guides the source Bot to end its stage silently.

One root request has at most four handoffs. A handoff cannot return to a Bot already on its path, and replaying the same send cannot write a second Message or Run.

A Bot works on one request at a time. Different Bots work in parallel. A Message from the Acting User MAY redirect that User's Run; a Message from another User waits in the Bot's queue.

Only the Acting User MAY stop or redirect a Run. Group membership gives no other User that authority.

## State and approvals

A Group's row in the roster shows the Group's name, its members, the latest Message, and the same states a Chat shows, as [Messaging](../product.md#state) states.

Waiting takes precedence over Working, Working over Unread, and Unread over idle.

Waiting is a Group state, but only the User whose request waits sees "Waiting for you". Other members see whom the Group waits for. A User's own wait takes precedence over another member's earlier wait.

Working means a Bot works in this Group. Unread is counted for the User reading the roster.

An Approval or a Question appears in the Group where the request was made. Every member sees it; the User the Bot acts for answers it, and the others see who it waits for.

An Approval shows the action, a redacted summary, and the cautions the Space records. A sensitive value never appears.

An Allow given in a Group covers one action. A lasting rule is given in a Chat, never in a Group.

Other members see the Bot, tool, cautions, and whom the Approval waits for. They receive no action arguments, command summary, directory, or working directory.

## Leaving and end

A member leaves a Group at any time. The Group Owner does not leave; the Group Owner MAY delete the Group.

Leaving stops only the leaving User's Runs and waiting requests in that Group. The Group and every other member's work continue.

Removing a member stops that member's queued and working Runs in the Group and ends their waiting requests. Other members' Runs continue.

A Group ends when its Group Owner deletes it. Its Runs and waiting requests end, and current members lose access to its record.

Deletion keeps the append-only record and File bytes for audit, but no client can read the deleted Group or its Files.

## Gaps

- Group memory, Group compaction, and Group Page sharing are not implemented yet.
- A Question Card and unattended Approval expiry are not implemented yet.
