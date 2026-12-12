# Notification

## Authority

Owned by [messaging](../product.md). Depends on [Messaging](../product.md#chat), [Group](../group/product.md), and [Space](../../space/product.md) for delivery, and delivers Task notices from [Board](../../board/product.md).

## Laws

1. A Notification names one Chat, Group, or Board and opens it.
2. A User is notified only of what they MAY read.
3. Nothing is sent by email.

## What starts a Notification

| Event | Notified | Opens at |
| --- | --- | --- |
| Chat work or `@Bot`/Reply Group work finishes or fails | Acting or requesting User | Reply Message |
| Board Task completes, fails, or blocks | Task owner | Task Thread or Card |
| [Automation](../../bot/automation/product.md) produces a result | Automation creator | Reply Message |
| Bot waits on Question, Approval, or Credential request | Acting User | Waiting Card |
| User addressed with `@` in Group or Board Thread | Addressed User | Addressing Message |
| Bot progress, stopped Run, or unaddressed Group/Board post | Nobody | — |

[Messaging](../product.md#waiting) owns wait rules and [State](../product.md#state) owns roster and header states.

## Mute controls

Users MAY mute one Bot, Group, Board, or Space across all devices without changing unread or waiting state; unmuting restores later delivery.

## Desktop activity

An **Active lease** is a desktop client's renewed, time-limited report of a focused, active window naming one Chat, Group, or Board.

| Notification | Push suppressed when |
| --- | --- |
| Completion (Bot or Board Task finish/failure) | User holds any fresh Active lease |
| Address (`@` mention) or Waiting Card | User holds a fresh Active lease for that Chat, Group, or Board |

- **Boundaries**: Suppressed pushes are skipped, never deferred, and the Space alone decides suppression. An Active lease suppresses push only—it MUST NOT alter unread/waiting state, presence, Automations, unattended expiry, or Unattended Run classification.

## Delivery

- **Electron desktop**: While unfocused, Electron shows native notices for received completion and waiting events (naming Bot and event, never content, honoring Mutes), opening the Chat. Native notices skip Web Push permission, Active leases, and `@` notices.
- **Web Push**: Browsers opt in per device (iOS and iPadOS require an installed Home Screen app, disclosed first); subscriptions bind to one device of a notified reader. Push sends directly over public HTTPS to globally routable addresses with redirects disabled and private targets refused, carrying event, sender, and same-origin URL without content or tokens.

## Gaps

- Native Android push delivery is outside this delivery path.
- The Electron desktop shell does not use Web Push and shows native notifications only while running.
- Electron native completion notices follow the Acting User instead of Group `@` rules, so unaddressed Group Runs can trigger native notices without Web Push.
- A departing Member's `Automation stopped` (`standing_stopped`) notice is push-only, opens `/`, has no roster or header state, and is omitted without Web Push.
- Board-scoped Notification routing, Board Mutes, and Board Active leases are not yet implemented.
