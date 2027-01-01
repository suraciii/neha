# Notifications

Neha can tell you when a Bot finishes or fails work, when it waits on a Question, Approval, Credential, or Control request, when it asks you to decide, advise, supply non-secret material, or review, and when someone addresses you in a Group or Board. An installed browser client and the Android app receive notices through push; the Electron desktop app draws its own system notifications. Notifications carry no work content and open the source Chat, Group, or Board, the **Waiting and progress** sheet, Computer settings, or the Space.

## What sends one

| Event | Web Push and Android | Desktop app |
| --- | --- | --- |
| A Bot posts a Question, Approval, Credential, or Control request | The User or Users who can answer it | The User the Bot acts for, unless its own Chat or Thread is on screen |
| A Bot asks you to decide, advise, supply non-secret material, or review (a summon) | The Users `ping_user` names, or the acting User alone | The same, while the window is not focused |
| A Task is blocked without a summon | No notice; it counts in the waiting number | The Task's owner and Group or Board members with Post, while the window is not focused |
| A Bot Run fails | The User the Run acts for; in a Group or Board, only when the Message addressed the Bot; an Automation's creator | The User the Run acts for, or an Automation's creator, while the window is not focused |
| A Bot marks a Task failed | The Task's owner | The Task's owner, while the window is not focused |
| A User addresses you with `@` in a Group or Board | You | You, while the window is not focused |
| A User addresses everyone with `@all`, or mentions every reader | Every other User member; the sender gets no notice | Every other User member who can read it, while the window is not focused |
| A Bot finishes a final 1:1 Chat reply, or an [Automation](automations.md) produces a result | The User the Bot acts for, or the Automation's creator | The same, while the window is not focused |
| A Local Computer you own needs an update | You, on your signed-in devices | No notice |
| An Automation you created stops because its Bot was deleted or the Bot's owner left the Space | You | You, while the window is not focused |
| A Bot posts ordinarily in a Group or Board without addressing anyone | Nobody | No notice |

A request notice asks you to act: a Card, a summon, a failed Run or Task, a mention, or a stopped Automation. A result notice reports an outcome: a final 1:1 reply, an Automation result, an `@all` announcement, or a Computer update. A Run that already sent a request notice does not also send a completion notice.

A failed Run that belongs to a Task is reported as a failed Task, not a second Run notice.

Progress, steps, stopped Runs, ordinary Group or Board Run ends, succeeded process-event follow-ups, and a Bot's free-text `@` mention send no notice. A final 1:1 reply stays silent while a background process, deferred wake, or Subagent continues in that Chat. A reply that ends without a Message sends no notice. A failed Run in a Group or Board sends a push notice only when the Message addressed the Bot, while the desktop app's native notice follows the Run's acting User.

A Bot asks you with the `ping_user` tool, which attaches a summon to its final Message: **Needs your decision.**, **Wants your input.**, **Needs information from you.**, or **Ready for your review.** A blocked Task without a `ping_user` kind appears as **Waiting for your reply.** in the desktop monitor's notice, and a failed Task sends **Could not finish.** The reason stays in the app, never in the notice. A Bot's free-text `@` mention sends nothing; the Bot uses a summon or a blocked Task to ask you.

A summon settles when a target User replies in its Conversation or Thread, when the same Bot posts again there, or when a client dismisses it. A reply from any User settles a summon that is attached only to a blocked Task. A blocked Task request settles when the Task leaves the blocked state or a client dismisses it; a failed Task request settles when the Task changes state or starts a new Run, or when a client dismisses it. A dismissed failed Task reopens when a later Run fails again. A blocked Task that a summon covers appears as that summon; if the summon ends while the Task stays blocked, the Task request appears on its own. A summon and a Task request age out after seven days.

The Task's owner and a Group or Board member with `Post` see a Task request; a summon is visible to the Users it targets. A waiting Card also shows on the roster row and in the Chat header, and its notification opens the request Card. A summon or Task request counts in the waiting number shown in the window title and the desktop badge, and `neha attention --json` reports it; Computer updates are reported separately and do not count in that number. The browser's **Waiting and progress** sheet, roster rows, and plain `neha attention` list show only hard waits; a summon or Task request has no row there, and its notice opens the Chat, Group, Board, Thread, or Message where it waits. A mute removes its scope's requests from the waiting number and from notices.

A blocked Task without a summon sends no push notice; it counts in the waiting number and the desktop monitor draws a notice for it from the waiting list.

On Android, the app shows the same push notices in two system channels: **Needs your attention** for request notices and **Replies and results** for result notices. Android's own channel settings can silence one class on that device; the Space's mutes still apply to both.

When several request notices arrive for you within 15 seconds, the first is delivered as usual and the later ones fold into one summary notice, **{count} more items need you.** (or **1 more item needs you.**), that opens the **Waiting and progress** sheet. The first notice still opens its own request. The fold applies to push; the desktop app draws its own notices one at a time.

## When a client cannot receive notifications

A client that cannot subscribe through Web Push says why and offers no enable control:

| State | What the client says |
| --- | --- |
| Insecure origin, including a `*.localhost` development address | Notifications need the Space's public HTTPS address |
| The Electron desktop shell | The desktop app shows native notifications; the operating system controls them |
| iPhone or iPad outside an installed Home Screen app | Add the current Space to the Home Screen and open it from there |
| The Android app's system WebView | Open Notifications in the Android app's settings: use built-in notifications or choose an installed UnifiedPush distributor, or open the Space in the browser and add it to the Home Screen |
| A browser without Web Push | This browser cannot receive notifications |

The Android app from [Use Neha on Android](android.md) runs the client in the system WebView, which has no browser Web Push. Open app settings from the Spaces list and choose Notifications: for a Hosted HTTPS Space, built-in notifications work without installing anything, and any installed UnifiedPush distributor is offered alongside them in the method picker. You can also open the Space in the browser from its public HTTPS origin and add it to the Home Screen.

## Enable Web Push

In **Settings → Preferences → Notifications**, check both the Space and the device. Muting the Space silences it on all your devices. Enabling push in this browser does not override that mute.

On an installed app, Neha offers **Enable notifications** on the first open, and on the Automations page while an active Schedule or Watcher is running. Nothing asks for browser permission until you choose that control.

Browser push needs the public HTTPS origin from [Serve a Space on a domain](deploying.md). A local Space uses a `*.localhost` browser host, so the device section explains when you need the Space's public HTTPS address.

### Android and desktop browsers

1. Install Neha from its public origin, or open it in a supported browser.
2. Open **Settings → Preferences → Notifications**.
3. Choose **Enable notifications**, and allow them in the browser.

### iPhone and iPad

Web Push on iOS and iPadOS works only in an app added to the Home Screen (iOS 16.4 or later).

1. Sign in and open the Space in Safari.
2. Tap Share, then **Add to Home Screen**.
3. Open the Space from the Home Screen.
4. Open **Settings → Preferences → Notifications**, choose **Enable notifications**, and allow them.

For more than one Space, repeat these steps for each Space. Each added Space is a separate app with its own notifications.

If you open a Space in Safari instead, Neha shows the Add to Home Screen hint and does not ask for permission.

A Space that is not running cannot send a notification. By default the Space connects to the push service directly. An Operator can configure an outbound proxy as described below.

## The desktop app

The Electron desktop app does not use Web Push and asks for no browser push permission. While the app runs with the Space loaded, its page asks the shell to draw native notices for the same request and result events as push, with these differences:

- A waiting Card notifies unless its own Chat or Thread is on screen; every other native notice appears only while the window is not focused.
- The title names the Bot or the Group or Board, and the body says what happened, never work content. A mention names the Group or Board and the actor. A summon's reason, a Task's title, and a Card's question stay in the app.
- Choosing the notice focuses the app. A completion opens its reply Message; a failure, summon, mention, or announcement opens its Message, Thread, or Conversation; a waiting Card opens its Chat, where the Card waits.
- The User's Mute settings for a Bot, Group, Board, or the whole Space apply before the notice is drawn.
- A Bot notice names the Run's own Bot, including a Run in a background Chat or Group.
- A native notice appears only while the app runs. Closing the app ends this path.
- The desktop app draws its own notices one at a time; it does not fold a burst into a summary.
- The desktop app draws no Computer update notice.

For a saved Hosted Space that is not open in the app and is not a Direct Space, the desktop shell watches that Space's waiting list. It draws one native notice for each new waiting item the Space reports: an Approval, Question, Credential, or Control request, a summon, or a blocked or failed Task request. It sends no result, mention, or announcement notice. The waiting count drives the menu and the Dock or taskbar badge.

The desktop app's page follows the Run's acting User for a waiting Card; the Space's waiting list and the desktop monitor follow every User the request is reported to, including a Local Computer's owner.

This path is not a Web Push subscription, and another client's Active lease does not drive it.

## Client activity

A browser or app client—on a desktop or on a phone—can report an **Active lease**: a time-limited report that you are actively using it for one Chat or Group. The report names no Message or work content and expires when renewals stop. A phone releases its lease as soon as it goes to the background; a desktop that loses focus keeps a lease without naming a Conversation for about two minutes, so a glance at another window is not treated as leaving.

| Notification | Push suppressed from your other devices |
| --- | --- |
| A Bot completes or fails work | While a fresh lease exists |
| A summon, a failed Task, or an `@all` announcement | While a fresh lease exists |
| An `@` address | While a fresh lease names that Group, Board, or Thread |
| A Question, Approval, Credential, or Control request | While a fresh lease names that request's Chat, Group, or Thread |
| A stopped Automation | While a fresh lease names its Conversation |
| A Computer update | Not by a lease; the Space-wide mute silences it |

A waiting card that is not about the Conversation on screen is not sent at once while you hold any lease: it waits about 60 seconds in the client, and reaches the channel only if it is still pending and you have not opened its Conversation by then.

The desktop app's native notice is a separate local path. A suppressed push is skipped, not sent later. See [Messaging](../specs/messaging/README.md) for notification principles.

## Mute and turn off

A User can mute Notifications within one scope.

| Scope | Where to change it |
| --- | --- |
| One Bot | **Notifications from {Bot name}** in the Bot's settings, the roster row menu, or `neha notification mute --bot <bot>` |
| One Group | The Group header or `neha notification mute --group <group>` |
| One Board | **… → Board notifications** on the Board or `neha notification mute --board <board>` |
| The whole Space | Settings → Preferences → Notifications or `neha notification mute --space` |

Use `neha notification list [--json]` to inspect active mutes and `neha notification unmute` with the same scope flag to turn notifications back on.

The individual-mute list in **Settings → Preferences → Notifications** appears only when at least one Bot, Group, or Board is muted. Neha hides it when no individual mutes exist.

Each mute belongs to you and applies across all your devices, including the desktop app's native notices. It does not change unread or waiting state, but it removes the scope's requests from the waiting number and stops their notices. Unmute to receive later notifications for that scope.

- **Turn off on this device** removes this browser's subscription. Other devices keep theirs.
- The browser's own site settings can also block notifications; Neha reports when that is the case.
- The desktop app's native notices follow the operating system's notification settings, not the browser's.

## Built-in Push Relay

A Deployment can relay Web Push for phones that cannot reach a browser vendor's
push service directly. The Host serves the relay at `/api/push-relay` on its
public HTTPS origin, and a Space advertises it as `relay_url` in `GET /api/push`.
A Local loopback deployment serves the relay routes on its loopback origin but
does not advertise a `relay_url`, so a phone never picks an unreachable address.
The relay accepts RFC 8030/8291 `aes128gcm` ciphertext and stores only the
encrypted bytes; the Space still encrypts every payload for its subscribed
device. A relay channel points at one device, belongs to the Account that
created it, and is retired after thirty days without a stream or poll. Pushing
to a channel does not count as activity, so a Space that keeps trying to reach
an abandoned device cannot keep its channel alive.

The Android app consumes this relay as its **Built-in notifications** transport: it creates one channel per Space from the Space's authenticated session when the Space's deployment advertises its own relay (or, when a deployment advertises none and for a Local/Direct Space, with the invite token of a **Custom Push Relay** configured in the Notifications panel), subscribes the Space to the returned `push_url`, and keeps one multiplexed stream per relay URL while real-time notifications are on. With real-time notifications off (battery-saving mode), the app polls and acknowledges messages about every 15 minutes through WorkManager instead. An account or invite token can hold at most five relay channels; turning notifications off or removing a Space deletes its channel and Space subscription. Installed UnifiedPush distributors remain available in the same method picker. A self-hosted `neha-relay` with `[push] enabled = true` serves the same interface from a pure in-memory mailbox (pending ciphertexts do not survive a relay restart); a Local Space started with `NEHA_PUSH_RELAY_URL` advertises that relay URL, and a Local or Direct Space can use it on Android after entering the relay address and invite token under **Custom Push Relay**.

The channel management routes live on the Host plane. A client calls
`POST /api/push-relay/channels` on the root origin with its Host Session as a
bearer token or cookie, or with a Space Session cookie; a Space Session binds
the channel to that Space, and removing the Member or deleting the Space deletes
the channel and its queued ciphertexts. A Space subdomain serves only that
Space, so a client on a Space subdomain sends relay requests to the root origin.
Signing out a Host Session deletes the channels it created, and disabling or
deleting an Account deletes all of its channels.

The relay is on by default. An Operator can turn it off with
`NEHA_PUSH_RELAY_ENABLED=0`; the whole `/api/push-relay` tree then answers
`404`. Each Account may hold five live relay channels, each channel keeps the
newest fifty undelivered messages for at most its TTL (at most 24 hours), and
each channel accepts at most sixty pushes a minute by default. A device receives
messages over one `POST /api/push-relay/stream` Server-Sent Events connection,
which multiplexes several channels, replays the backlog, and sends a keep-alive
comment every four minutes. The stream takes its channel credentials in the
JSON body or the `Authorization` header, never in the URL.

When a Deployment terminates TLS behind a reverse proxy, disable response
buffering on `/api/push-relay/stream` and keep the proxy read timeout longer
than four minutes, as [Serve a Space on a domain](deploying.md#terminate-tls)
shows. Without that, proxies buffer the Server-Sent Events stream or close it
between keep-alives.

A Cluster Deployment can deliver to its own relay through a private address
instead of the public origin. Set `NEHA_PUSH_RELAY_INTERNAL_URL` to the
deployment-internal base (for example `http://neha-host:7337/api/push-relay`).
Only a subscription whose endpoint is exactly the advertised relay URL plus
`/push/<channel>` is sent there; every other push endpoint still resolves
through the public address policy. The private request still carries the public
relay `Host`, so an internal ingress or proxy in front of the Host must route
that hostname rather than the private service name. The internal delivery skips
the outbound proxy and the public-DNS check for that trusted address only.

Instant cross-Pod wake uses PostgreSQL `LISTEN`/`NOTIFY` on the Host connection.
A transaction-pooling PgBouncer in front of the database does not keep the
session, so an open stream on another Host Pod falls back to rechecking its
backlog every two seconds: delivery remains bounded and reliable, just less
immediate. Point the Host at a direct connection or a session-pooling endpoint
when instant wake is required.

Subscriptions are bounded per Account and per Space: one Account may register
up to ten devices in one Space, and one Space holds up to two hundred devices
in total. Enabling push on a device past either bound reports that the device
limit is reached.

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

## Privacy

The Space encrypts each Web Push payload for the browser that subscribed. Your browser vendor's push service delivers the encrypted bytes and sees the endpoint, timing, and payload size, not the Bot's name or the Chat. The notification names what happened and who caused it, not the Message or work content; open it to read the Chat. A summon, Card, or Task notice names only the Bot or container and the kind of request; a summon's reason, a Task's title, and a Card's question stay in the app.

The desktop app draws its native notice locally. Its title and body name the Bot or container and what happened, never work content, and the operating system's notification center may keep them according to its own settings.

Subscriptions and the VAPID signing key stay in the Space's database. The key is sealed with the Space's secrets; keep the master key with your backup. Replacing that key silently would invalidate every subscription, so Neha never rotates it on its own.

## Troubleshooting

| What you see | What to check |
| --- | --- |
| Notifications says the Space needs its public HTTPS address | Open the Space at its public HTTPS origin; a `*.localhost` or loopback address cannot subscribe. |
| Notifications says the browser cannot receive them | The browser does not support Web Push; try a current Chrome, Edge, Firefox, or Safari. |
| Notifications says to use UnifiedPush or Home Screen on Android | Open Notifications in the Android app's settings: enable built-in notifications per Space for a Hosted HTTPS Space, configure a Custom Push Relay for a Local or Direct Space, or pick an installed UnifiedPush distributor; without any of these, open the Space in your browser and add it to the Home Screen. |
| Built-in notifications show Sign in again or Reconnect needed | Sign in to that Space again in Neha, or turn its notifications off and on to replace an expired relay channel. |
| Built-in notifications arrive late while Neha is in the background | Check that real-time notifications is on, and open the battery settings shortcut in Notifications to stop Android from optimizing Neha's background battery use. |
| Notifications says the desktop app shows native notices | Expected: the Electron shell does not subscribe to Web Push. |
| The desktop app shows no native notice | The window is focused (a waiting Card only needs its own Chat or Thread on screen), Mute applies to the Bot, Group, Board, or whole Space, the app is not running, the operating system blocks its notifications, or the event sends no notice (progress, a stopped Run, an ordinary Group or Board end, or a Bot's free-text mention). |
| A native notice opens the Chat but not a Card | A waiting notice opens its Chat or Thread; the request Card waits there. A completion notice opens its reply Message; a summon notice opens its Message, and a failed Task notice opens its Thread. |
| Several requests arrive at once | The first request notice is delivered, and later request notices within 15 seconds fold into one summary notice that opens the **Waiting and progress** sheet. |
| A Bot wrote `@you` in a Group and no notice arrived | A Bot's free-text mention sends no notice. The Bot asks with a summon or a blocked Task instead; open the Chat to read the Message. |
| Add to Home Screen hint on iPhone | Add the current Space from Safari's Share menu and open it from the Home Screen. |
| Notifications are blocked | Allow notifications for this site in the browser's settings, or for the installed app in system settings on iPhone and iPad. Neha shows the recovery path in Settings and rechecks when you return to the page without asking for permission again. |
| Nothing arrives | Check Mute settings for the Bot, Group, Board, and whole Space, this device's notification setting, and whether the Space is running. |
| `push.fail` reports `dns_non_public` | Configure `NEHA_PUSH_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`, or set `NEHA_PUSH_ALLOW_BENCHMARK_IP=1` only when the network uses the `198.18.0.0/15` Fake-IP range. |
| `push.fail` reports `timeout`, `connect`, or `tls` | Check outbound firewall, proxy, DNS, and TLS reachability to the browser vendor's push service. |
| One device stops trying after repeated failures | Its in-memory cooldown is active. Wait for the cooldown or restart the Space; a successful delivery clears it immediately. |
| Your phone stays quiet while you work at a desktop | A completion, a summon, a failed Task, or an `@all` announcement is skipped, not deferred, while a browser client's desktop lease is fresh; a waiting request or an `@` address still arrives unless you have that Chat, Group, or Thread open. |
| The control says notifications are unavailable | The Space could not create its VAPID key or read its push state; check its logs and the Space database. |
