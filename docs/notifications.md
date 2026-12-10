# Notifications

An installed browser client can tell you when a Bot finishes or fails work or waits on a Question, Approval, or Credential request Card. It can also tell you when someone addresses you in a Group. Notifications are opt-in on each device, carry no work content, and open the source Chat or Group.

## What sends one

| Event | Who gets notified |
| --- | --- |
| A Bot completes or fails work in a Chat | The User the Bot acts for |
| You address a Bot in a Group, and it completes or fails that request | You |
| An [Automation](automations.md) produces a result | The User who created the Automation |
| A Bot posts a Question, Approval, or Credential request Card | The User the Bot acts for |
| Someone addresses you with `@` | You |
| Someone uses `@all` | Every User member, including the sender when the sender is a User |
| A Bot posts ordinarily in a Group without addressing anyone | Nobody |

Progress, steps, stopped runs, and ordinary Group posts send no notification. A waiting request also shows on the roster row and in the Chat header; its notification opens the request Card, including a Question Card in a Group.

## Enable

Notifications need the public HTTPS origin from [Serve a Space on a domain](deploying.md). A local Space uses a `*.localhost` browser host, so Settings → Notifications says that notifications need the Space's public HTTPS address. Web Push is not available from an insecure origin.

The Electron desktop app does not use Web Push. It shows its own system notification when a Bot finishes or waits while the window is not focused; your operating system's notification settings control them, and the Bot, Group, and Space mutes still apply. Open the Chat by choosing the notification.

### Android and desktop browsers

The Android app from [Use Neha on Android](android.md) cannot enable
notifications: Android's system WebView has no Web Push, so Settings → Notifications
says so and suggests adding the Space to your browser's Home Screen. Install the
browser client instead.

1. Install Neha from its public origin, or open it in a supported browser.
2. Open **Settings → Personal → Notifications**.
3. Choose **Enable notifications**, and allow them in the browser.

### iPhone and iPad

Web Push on iOS and iPadOS works only in an app added to the Home Screen (iOS 16.4 or later).

1. Open the Space in Safari.
2. Tap Share, then **Add to Home Screen**.
3. Open Neha from the Home Screen.
4. Open **Settings → Personal → Notifications**, choose **Enable notifications**, and allow them.

If you open the Space in Safari instead, Neha shows the Add to Home Screen hint and does not ask for permission.

A Space that is not running cannot send a notification. By default the Space connects to the push service directly. An Operator can configure an outbound proxy as described below.

## Self-hosting proxies

Web Push must reach the browser vendor's push service. A network that requires
an outbound proxy can configure one for the Space:

| Variable | Meaning |
| --- | --- |
| `NEHA_PUSH_PROXY` | Explicit proxy URL for Web Push. It takes precedence over the standard proxy variables. |
| `HTTPS_PROXY` / `ALL_PROXY` | Standard outbound proxy variables, honored when `NEHA_PUSH_PROXY` is not set. Their lowercase forms are also honored. |
| `NEHA_PUSH_ALLOW_BENCHMARK_IP` | Set to `1` to allow DNS answers in `198.18.0.0/15`, the Fake-IP range used by Clash/Mihomo-style transparent proxies. The default is `0`. |

An explicit proxy resolves the push endpoint itself. Configure only a proxy you
trust: the proxy sees the endpoint and the encrypted request. Neha still
resolves the endpoint locally and applies the same public-address policy before
using a proxy, so a proxy does not turn a subscription into a private-network
probe. Loopback, private, link-local, unique-local, and cloud-metadata addresses
are refused, including after DNS resolution. The benchmark exception permits
only `198.18.0.0/15`; it does not permit `127.0.0.1`,
`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, IPv6 ULA,
or metadata addresses.

If a push endpoint resolves only to a refused address, the warning
`push.fail` carries `error_kind="dns_non_public"`, `status=0`, and a hint pointing
to this section. Other failures carry a bounded `error_kind` such as `timeout`,
`connect`, `tls`, `transport`, or `http_status`; an HTTP failure also carries its
numeric `status`. Diagnostics never record the full endpoint URL, subscription
keys, authorization header, or payload.

After three consecutive failures for one subscription, Neha cools that device
down in memory for 1 minute. Further failed attempts after the cooldown use 5
minutes and then 15 minutes. A successful delivery clears the cooldown. A `404`
or `410` removes the subscription instead. Cooldowns are not persisted and are
forgotten on restart; a notification skipped during a cooldown is not queued or
sent later.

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

Subscriptions and the VAPID signing key stay in the Space's database. The key is sealed with the Space's secrets; keep the master key with your backup. Replacing that key silently would invalidate every subscription, so Neha never rotates it on its own.

## Troubleshooting

| What you see | What to check |
| --- | --- |
| Notifications says the Space needs its public HTTPS address | Open the Space at its public HTTPS origin; a `*.localhost` or loopback address cannot subscribe. |
| Notifications says the browser cannot receive them | The browser does not support Web Push; try a current Chrome, Edge, Firefox, or Safari. |
| Notifications says the Android app cannot receive them | Android's WebView has no Web Push; add the Space to your browser's Home Screen. |
| The desktop app shows system notifications | Expected: the Electron shell shows its own native notification while the window is not focused. |
| Add to Home Screen hint on iPhone | Install from Safari's Share menu and open the installed app. |
| Notifications are blocked | Allow notifications for this site in the browser's settings. |
| Nothing arrives | Check the Bot, Group, and Space mutes, this device's notification setting, and whether the Space is running. |
| `push.fail` reports `dns_non_public` | Configure `NEHA_PUSH_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`, or set `NEHA_PUSH_ALLOW_BENCHMARK_IP=1` only when the network uses the `198.18.0.0/15` Fake-IP range. |
| `push.fail` reports `timeout`, `connect`, or `tls` | Check outbound firewall, proxy, DNS, and TLS reachability to the browser vendor's push service. |
| One device stops trying after repeated failures | Its in-memory cooldown is active. Wait for the cooldown or restart the Space; a successful delivery clears it immediately. |
| Your phone stays quiet while you work at a desktop | A completion's push is skipped, not deferred, while your desktop lease is fresh; a waiting request or an `@` address still arrives unless you have that Chat or Group open. |
| The control says notifications are unavailable | The Space could not create its VAPID key or read its push state; check its logs and the Space database. |
