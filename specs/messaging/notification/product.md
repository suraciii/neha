# Notification

## Authority

Owned by messaging. A Notification depends on [Chat](../chat/product.md) and [Group](../group/product.md) for what happened and on [Space](../../space/product.md) for reaching the client.

## Laws

1. A Notification names one Chat or Group and opens it.
2. A User is notified only of what they can read.
3. Nothing is sent by email.

## What starts a Notification

| Event | Who is notified |
| --- | --- |
| A Bot finishes work | The User it acts for, in a Chat; in a Group only at the Everything level |
| A Bot waits for a User: a Question, an Approval, or a Credential request | The User it acts for |
| A User is addressed with `@` in a Group | That User |
| `@all` in a Group | Every member |
| A Bot posts in a Group without addressing anyone | Nobody |

A Bot's progress never starts a Notification, and a stopped Run starts none: it leaves no reply, and its end is not the Bot finishing work.

## Needs attention

A waiting Approval, Credential request, or takeover request waits for the User's answer. The client shows no Needs attention view.

The state shows on the Bot's roster row and in the Chat's header. The row names the reason the Bot waits, and the header keeps its waiting pill while its Chat waits.

The pill opens the Approval or Credential request Card that asked.

The client lists only what the User can read.

The wait ends when the User answers it, when the User takes control of the screen or declines the takeover request, or when the User stops or redirects the Run.

The state is a projection of the record, not a second stream of Messages.

A Notification for a waiting item points at that item.

## Default levels

| Conversation | By default, a User is notified of |
| --- | --- |
| Chat | Every result, Question, and Approval from the Bot |
| Group | Being addressed, and a Bot waiting for them |

## Overrides

A User sets a level on any Chat or Group.

| Level | What arrives |
| --- | --- |
| Everything | Every Message from a Bot |
| Addressed and waiting | Mentions, and a Bot waiting for the User |
| Off | Nothing |

A User can mute the whole Space for a time. A mute silences every device.

## Delivery

A Notification arrives as a system notification on the User's desktop and phone, and as the Chat's state on the Bot's roster row.

A browser receives Web Push only after the User enables notifications on that device. On iOS and iPadOS, Web Push is available only to an installed Home Screen app; the client shows that prerequisite instead of asking for permission.

A subscription belongs to one device. The Space stores it and sends only to the devices of the User it acts for, over a public HTTPS push service. It connects directly and resolves only globally routable addresses; redirects stay disabled and a private destination is refused.

The payload names the Bot and what happened, not the content of the work, and carries a same-origin address, never a token.

Opening a Notification opens the Chat or Group at the Message that started it. A result opens the Bot's reply Message; a waiting Approval or Credential request opens its Card.

## Gaps

- A Question has no record event yet; the roster row and the Chat header name only the Approvals and Credential requests the record holds.
- Groups, `@` mentions, Questions, and per-conversation levels are not implemented. Web Push in this build covers one-to-one Chats.
- The client's Space mute lasts one hour.
- The Electron desktop shell does not use Web Push in this build; use the installed browser app.
