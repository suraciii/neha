# Automations

An Automation is recurring or watched work a User gives a Bot once to run unattended on a Schedule or when a Watcher's command output changes. This page states triggers, Firings, and protections; [design.md](design.md) states scheduling and replay invariants.

## Authority

Owned by bot. Depends on [Space](../../space/product.md#runaway-controls) for runaway controls, [Notification](../../messaging/notification/product.md#what-starts-a-notification) for result delivery, [Billing](../../billing/product.md) for Hosted Compute admission and quotas, and [Approvals](../approvals/product.md#expiry-and-cancellation) for unattended expiry.

## Laws

1. Every repeating Schedule or Watcher interval MUST be at least 5 minutes; shorter intervals are refused naming the minimum.
2. An unchanged Watcher check MUST start no Run, use no Model, post no Message, send no Notification, and count as no failure.
3. An Automation MUST NOT overlap its own active Run; a Firing due while its earlier Run is active records as `skipped`.
4. Only the creator and the Bot's owner MAY modify, pause, resume, run now, or delete an Automation, or read a Firing's Run status, error, and output.

## Triggers

| Trigger | Configuration | Firing behavior |
| --- | --- | --- |
| Schedule | One-time or daily, weekly, monthly, or custom repeat; saves creation time zone | Starts one Unattended Run unless skipped |
| Watcher | One command and an interval (default 15 minutes) | Runs the command on the Bot's Computer and compares `(stdout, exit code)` against the previous Watcher fingerprint |

- **Watcher baseline & change**: First check sets the baseline (`checked`); changed fingerprints start one Unattended Run receiving before and after output and exit codes.
- **SSH & Hosted Computers**: A Watcher on an SSH Computer MUST have a command Allow rule bound to `(Bot, Acting User, Computer)`; read-only SSH Computers run no check. Creating a Watcher on a worker-backed Hosted Computer MUST state that each check runs there and meters as Hosted Compute.

## Creation and management

- **Conversation-only editing**: Any User permitted to use the Bot (and address it in a Group) creates or edits Automations in Conversation; no manual form exists.
- **Visibility & controls**: The Automations tab lists readable Automations (name, `When to run`, next run, state, recent 20 Firings); Conversation readers see metadata plus Firing time and outcome. Only creator and Bot owner see Run status, error, and output, plus Pause or Resume, Run now, Delete, and Edit (opens Chat).

## Firings

Identified by `(Automation, original due time)`. `Run now` records request time as due time under the same no-overlap, concurrency, and hourly limits, running one Watcher check (`checked` or `started`) for Watchers.

| Outcome | Recorded state |
| --- | --- |
| `started` | One Unattended Run and its Run ID (noting Watcher change); retains final Run outcome including `failed` |
| `skipped` | No Run and one reason: prior Run active, paused, miss over 24 hours, disabled creator, lost Bot access, Space concurrency or hourly limit, Model quota, or Hosted Compute admission refusal |
| `checked` | Watcher baseline or matching fingerprint with no Run, Message, Notification, Model usage, or failure |

Started Firings run as the creator in the source Chat or Group and deliver results and Notifications there.

## Protection and lifecycle

An active Automation is neither `done` nor deleted. Space configuration MAY override numeric defaults; Space-wide concurrency, frequency, and Admin pause in [Runaway controls](../../space/product.md#runaway-controls) also apply.

| Protection | Default | Behavior |
| --- | --- | --- |
| No overlap | Always | Later Firing records `skipped` while prior Run is active |
| Failure pause | 5 consecutive failed Runs | Automation pauses and posts why in the source Conversation |
| Active Automations per Bot | 50 | Over-limit create changes nothing |
| Per-Run limits | 1 hour / 200 Actions | Stricter defaults than ordinary Runs; Space `[limits]` overrides |

- **Catch-up & completion**: After Space or Local Computer downtime, only the latest missed Firing runs within the 24-hour default window (receiving original due time and current time). Older misses record `skipped` without counting as failures; one-time Automations move to `done` after finishing until deleted.
- **Unattended expiry**: Automation Runs are [Unattended Runs](../../../CONTEXT.md) using the 30-minute default unattended request expiry.

## Gaps

- A Watcher that asks the Bot's Model to judge command output is not available.
- Automations have no event triggers from webhooks, email, or external chat services.
- Automations accept no cron or RRULE expression and have no visual workflow editor.
