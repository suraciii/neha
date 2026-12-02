# Notification

## Authority

Owned by [messaging](../product.md). A Notification depends on [Chat](../chat/product.md) and [Group](../group/product.md) for what happened and on [Space](../../space/product.md) for reaching the client.

## Laws

1. A Notification names one Chat or Group and opens it.
2. A User is notified only of what they can read.
3. Nothing is sent by email.

## What starts a Notification

| Event | Who is notified |
| --- | --- |
| A Bot finishes work | The User it acts for, in a Chat; in a Group, the User who explicitly addressed the Bot or created the Standing Work |
| A Bot waits for a User: a Question, an Approval, or a Credential request | The User it acts for |
| A User is addressed with `@` in a Group | That User |
| `@all` in a Group | Every member |
| A Bot's ordinary Group post without addressing anyone | Nobody; a Standing Work result follows the completion row above |

A Bot's progress never starts a Notification, and a stopped Run starts none: it leaves no reply, and its end is not the Bot finishing work.

## Needs attention

A Notification for a waiting item points at that item. [Messaging](../product.md#waiting) states what waits and when the wait ends, and [State](../product.md#state) states where the wait shows.

The header keeps its waiting pill while its Chat waits, and the pill opens the Approval or Credential request Card that asked.

## Mute controls

A User can mute one Bot, one Group, or the whole Space. A mute silences every device and changes no Conversation state.

The Client suppresses a phone Notification while the same User is actively using the desktop app. The Conversation still keeps its unread and waiting state.

## Delivery

A Notification arrives as a desktop system notification, as a phone Web Push notification from an installed browser app, and as the Chat's state on the Bot's roster row. A native Android push service is not part of this delivery path.

A browser receives Web Push only after the User enables notifications on that device. On iOS and iPadOS, Web Push is available only to an installed Home Screen app; the client shows that prerequisite instead of asking for permission.

A subscription belongs to one device. The Space stores it and sends only to the devices of each notified User who can read the source, over a public HTTPS push service. It connects directly and resolves only globally routable addresses; redirects stay disabled and a private destination is refused.

The payload names the Bot and what happened, not the content of the work, and carries a same-origin address, never a token.

Opening a Notification opens the Chat or Group at the Message that started it. A result opens the Bot's reply Message; a waiting Approval or Credential request opens its Card.

## Gaps

- A Question has no record event yet; the roster row and the Chat header name only the Approvals and Credential requests the record holds.
- Questions and mute controls are not implemented. Group unread and waiting state are implemented, while Web Push in this build still covers one-to-one Chats.
- The client's Space mute lasts one hour.
- The Electron desktop shell does not use Web Push in this build; use the installed browser app.
