# Notification

## Authority

Owned by [messaging](../product.md). A Notification depends on [Chat](../chat/product.md), [Group](../group/product.md), and [Space](../../space/product.md) for reaching the client, and delivers Task notices emitted by [Board](../../board/product.md).

## Laws

1. A Notification names one Chat, Group, or Board and opens it.
2. A User is notified only of what they can read.
3. Nothing is sent by email.

## What starts a Notification

| Event | Who is notified |
| --- | --- |
| A Bot completes or fails work in a Chat | The User it acts for |
| A User explicitly addresses a Bot in a Group with `@Bot` or a reply, and the Bot completes or fails that request | That User |
| A Board Task completes, fails, or becomes blocked | The Task owner |
| An [Automation](../../bot/product.md#automations) produces a result | The User who created the Automation |
| A Bot waits for a User: a Question, an Approval, or a Credential request | The User it acts for |
| A User is addressed with `@` in a Group or Board Thread | That User |
| A Bot's ordinary Group or Board post without addressing anyone | Nobody |

A Bot's progress never starts a Notification, and a stopped Run starts none: it leaves no reply, and its end is not the Bot finishing work.

## Needs attention

A Notification for a waiting item points at that item. [Messaging](../product.md#waiting) states what waits and when the wait ends, and [State](../product.md#state) states where the wait shows.

The header keeps its waiting pill while its Chat waits, and the pill opens the waiting Card that asked.

## Mute controls

A User can mute Notifications within one scope.

| Scope | What the User silences |
| --- | --- |
| One Bot | Notifications about that Bot |
| One Group | Notifications in that Group |
| One Board | Notifications in that Board |
| The whole Space | Notifications in the Space |

Each mute belongs to one User and silences every device that belongs to that User. A mute MUST NOT change any Chat's, Group's, or Board's unread or waiting state.

Ending a mute restores later delivery for that scope.

## Desktop activity

An **Active lease** is a desktop client's time-limited report that its User is actively using it for one Chat, Group, or Board. Only a desktop client reports one, while its window is visible and focused and the User has interacted recently.

The lease names the open Chat, Group, or Board. The client renews it at intervals, and it expires when renewals stop.

The Space uses the User's fresh Active leases to suppress push delivery.

| Notification | Push suppressed when |
| --- | --- |
| Completion: a Bot's completed or failed result, or a Board Task completion or failure | The User has a fresh Active lease |
| Address: a User is named with `@` | The User has a fresh Active lease that names the Group or Board of the Message |
| Waiting: a Question, an Approval, or a Credential request | The User has a fresh Active lease that names the request's Chat, Group, or Board |

Without the listed condition, the usual delivery rules apply.

A suppressed push is skipped, not deferred.

An Active lease suppresses push delivery only. It MUST NOT change any Chat's, Group's, or Board's unread or waiting state.

It is neither a read receipt nor presence. It does not delay Automations or an unattended request's expiry.

The Run's source decides whether it is an Unattended Run, not the Active lease.

## Delivery

A Notification arrives as a desktop system notification, as Web Push from an installed browser app, and as Chat, Group, or Board state on the roster row and in the header.

The Electron desktop shell draws its own system notification from the completion and waiting events this client already receives, while its window is not focused. Its payload names the Bot and what happened, never work content, and the page applies the User's Bot, Group, Board, and Space mutes first.

This path chooses a completion notice by the Run's acting User rather than by the Group address rule: an unaddressed Group Run that this User's own Message started still shows a native notice, while Web Push sends none.

This path sends no `@` address notification, keeps no Active lease, and opens the named Chat rather than a Card when the User chooses it. The shell asks for no Web Push permission.

A browser receives Web Push only after the User enables notifications on that device. On iOS and iPadOS, Web Push is available only to an installed Home Screen app; the client shows that prerequisite instead of asking for permission.

A subscription belongs to one device. The Space stores it and sends only to the devices of each notified User who can read the source, over a public HTTPS push service. It connects directly and resolves only globally routable addresses; redirects stay disabled and a private destination is refused.

The payload names what happened and who caused it: Bot work names the Bot, and `@` addressing names the sender. It carries no work content or token and carries a same-origin address.

| A Notification for | Opens at |
| --- | --- |
| A Bot result | The Bot's reply Message |
| A Question, an Approval, or a Credential request | That Card, including a Question Card in a Group or Board Thread |
| A User address | The Message that addressed the User |

The Space decides whether to suppress push delivery from the User's Active lease. The client and service worker MUST NOT repeat that decision.

## Gaps

- A native Android push service is outside this delivery path.
- The Electron desktop shell does not use Web Push; it shows a native notification only while the app is running.
- The Electron desktop shell's native completion notice follows the Run's acting User rather than the Group address rule; an unaddressed Group Run the User started can show a native notice while Web Push sends none.
- A departing Member's `Standing Work stopped` notice is push-only and opens `/`. It has no roster row or header state, and a deployment without Web Push does not show it.
- Board-scoped Notification routing, Board mutes, and Board Active leases are not yet implemented.
