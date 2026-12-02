# Notifications

An installed browser client can tell you when a Bot finishes or fails work or waits on a Question, Approval, or Credential request Card. It can also tell you when someone addresses you in a Group. Notifications are opt-in on each device, carry no work content, and open the source Chat or Group.

## What sends one

| Event | Who gets notified |
| --- | --- |
| A Bot completes or fails work in a Chat | The User the Bot acts for |
| You address a Bot in a Group, and it completes or fails that request | You |
| A Bot posts a Question, Approval, or Credential request Card | The User the Bot acts for |
| Someone addresses you with `@` | You |
| Someone uses `@all` | Every User member, including the sender when the sender is a User |
| A Bot posts ordinarily in a Group without addressing anyone | Nobody |

Standing Work is unavailable; its result recipient is defined in the [Notification contract](../specs/messaging/notification/product.md#what-starts-a-notification).

Progress, steps, stopped runs, and ordinary Group posts send no notification. A waiting request also shows on the roster row and in the Chat header; its notification opens the request Card, including a Question Card in a Group.

## Enable

Notifications need the public HTTPS origin from [Serve a Space on a domain](deploying.md). A local Space uses a `*.localhost` browser host and does not register the service worker, so the notification control does not appear there. The Electron desktop shell does not use Web Push either; use the installed browser app on the public origin.

### Android and desktop browsers

The Android app from [Use Neha on Android](android.md) cannot enable
notifications: Android's system WebView has no Web Push, so the app offers no
notification control. Install the browser client instead.

1. Install Neha from its public origin, or open it in a supported browser.
2. Open **Notifications** at the foot of the roster.
3. Choose **Enable notifications**, and allow them in the browser.

### iPhone and iPad

Web Push on iOS and iPadOS works only in an app added to the Home Screen (iOS 16.4 or later).

1. Open the Space in Safari.
2. Tap Share, then **Add to Home Screen**.
3. Open Neha from the Home Screen.
4. Open **Notifications** at the foot of the roster, choose **Enable notifications**, and allow them.

If you open the Space in Safari instead, Neha shows the Add to Home Screen hint and does not ask for permission.

A Space that is not running cannot send a notification. The Space connects to the push service directly; a mandatory outbound HTTP proxy would block notifications.

## Mute and turn off

A User can mute Notifications within one scope.

| Scope | Where to change it |
| --- | --- |
| One Bot | The Bot's details panel or roster row menu |
| One Group | The Group header |
| The whole Space | Settings → Notifications |

Each mute belongs to you and applies across all your devices. It does not change unread or waiting state. Unmute to receive later notifications for that scope.

- **Turn off on this device** removes this browser's subscription. Other devices keep theirs.
- The browser's own site settings can also block notifications; Neha reports when that is the case.

## Desktop activity

While you actively use a desktop client, it reports which Chat or Group you have open. The report names no Message or work content and expires when you stop using that client.

| Notification | While your desktop lease is fresh |
| --- | --- |
| A Bot completes or fails work | No device gets a push notification |
| An `@` address or `@all` | Your devices stay quiet only when the lease names that Group |
| A Question, Approval, or Credential request | Your devices stay quiet only when the lease names that request's Chat or Group |

If you have another Chat or Group open, your phone still notifies you about a waiting request or an `@` address. A suppressed push is skipped, not sent later. The [Notification contract](../specs/messaging/notification/product.md#desktop-activity) defines the lease's full boundaries.

## Privacy

The Space encrypts each payload for the browser that subscribed. Your browser vendor's push service delivers the encrypted bytes and sees the endpoint, timing, and payload size, not the Bot's name or the Chat. The notification names what happened and who caused it, not the Message or work content; open it to read the Chat.

Subscriptions and the VAPID signing key stay in the Space's home. The key is sealed with the Space's secrets; keep the master key with your backup. Replacing that key silently would invalidate every subscription, so Neha never rotates it on its own.

## Troubleshooting

| What you see | What to check |
| --- | --- |
| No **Notifications** control | The Space is not on a public HTTPS origin, the browser does not support Web Push, or this is the Electron desktop shell. |
| Add to Home Screen hint on iPhone | Install from Safari's Share menu and open the installed app. |
| Notifications are blocked | Allow notifications for this site in the browser's settings. |
| Nothing arrives | Check the Bot, Group, and Space mutes, this device's notification setting, and whether the Space is running. |
| Your phone stays quiet while you work at a desktop | A completion's push is skipped, not deferred, while your desktop lease is fresh; a waiting request or an `@` address still arrives unless you have that Chat or Group open. |
| The control says notifications are unavailable | The Space could not create its VAPID key or read its push state; check its logs, the `secrets` directory, and `state/push.json`. A corrupt state file is left untouched; repair or remove it after a backup and restart. |
