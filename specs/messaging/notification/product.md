# Notification

## Authority

Owned by [messaging](../product.md). A Notification depends on [Messaging](../product.md#chat), [Group](../group/product.md), and [Space](../../space/product.md) for client delivery, and delivers Task notices emitted by [Board](../../board/product.md).

## Laws

1. A Notification names one Chat, Group, or Board and opens it.
2. A User is notified only of what they MAY read.
3. Nothing is sent by email.

## What starts a Notification

| Event | Notified |
| --- | --- |
| A Bot completes or fails work in a Chat | Acting User |
| A Bot completes or fails a Group request started by `@Bot` or a Reply | Requesting User |
| A Board Task completes, fails, or becomes blocked | Task owner |
| An [Automation](../../bot/automation/product.md) produces a result | Automation creator |
| A Bot waits on a Question, Approval, or Credential request | Acting User |
| A User is addressed with `@` in a Group or Board Thread | Addressed User |
| A Bot posts in a Group or Board without addressing anyone | Nobody |

Bot progress never starts a Notification. A stopped Run starts none because it leaves no reply and is not completed work.

## Needs attention

A Notification for a waiting item opens that Card. [Messaging](../product.md#waiting) owns wait rules and [State](../product.md#state) owns roster and header states; the header keeps its waiting pill while waiting.

## Mute controls

| Scope | Silenced |
| --- | --- |
| One Bot | Notifications about that Bot |
| One Group | Notifications in that Group |
| One Board | Notifications in that Board |
| Whole Space | Notifications in that Space |

Each Mute belongs to one User and silences all of that User's devices without changing unread or waiting state. Ending a Mute restores later delivery for that scope.

## Desktop activity

An **Active lease** is a desktop client's time-limited report that its User is actively using a visible, focused window with recent interaction for one named Chat, Group, or Board. The client renews it at intervals, and it expires when renewals stop.

| Notification | Push suppressed when |
| --- | --- |
| Completion (Bot result or failure, or Board Task completion or failure) | User holds any fresh Active lease |
| Address (`@` mention) | User holds a fresh Active lease naming that Group or Board |
| Waiting (Question, Approval, or Credential request) | User holds a fresh Active lease naming that Chat, Group, or Board |

- **Suppression semantics**: Without a matching lease, normal delivery applies; a suppressed push is skipped, never deferred.
- **Boundaries**: An Active lease suppresses push delivery only and MUST NOT alter unread or waiting state. It is neither presence nor a read receipt, does not delay Automations or unattended expiry, and never determines whether a Run is an Unattended Run.

## Delivery

Notifications arrive via desktop system notifications, Web Push for installed browser apps, and roster or header state. The Space alone decides Active-lease push suppression; clients and service workers MUST NOT repeat that decision.

- **Electron desktop path**: While unfocused, Electron draws native notices from received completion and waiting events, naming Bot and event (never work content) after applying Mutes.
- **Electron path limits**: Native notices follow the Acting User instead of Group `@` rules, omit `@` notices and Active leases, and skip Web Push permission. Choosing one opens the Chat rather than a Card.
- **Web Push enrollment**: Browsers receive Web Push only after per-device opt-in. On iOS and iPadOS, Web Push requires an installed Home Screen app, and the client shows that prerequisite before asking permission.
- **Push transport**: Each subscription belongs to one device, sent only to devices of notified readers over a public HTTPS push service. The Space connects directly to globally routable addresses only, with redirects disabled and private destinations refused.
- **Payload**: Names what happened and who caused it (Bot name or `@` sender) with a same-origin target URL and no work content or token.

| Notification for | Opens at |
| --- | --- |
| Bot result | Bot's reply Message |
| Question, Approval, or Credential request | That Card, including in a Group or Board Thread |
| User `@` address | Addressing Message |

## Gaps

- Native Android push delivery is outside this delivery path.
- The Electron desktop shell does not use Web Push and shows native notifications only while running.
- Electron native completion notices follow the Acting User instead of Group `@` rules, so unaddressed Group Runs can trigger native notices without Web Push.
- A departing Member's `Automation stopped` (`standing_stopped`) notice is push-only, opens `/`, has no roster or header state, and is omitted without Web Push.
- Board-scoped Notification routing, Board Mutes, and Board Active leases are not yet implemented.
