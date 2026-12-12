# Automations

## Authority

Owned by bot; [design.md](design.md) states scheduling and replay invariants. Depends on [Space](../../space/product.md#runaway-controls), [Notification](../../messaging/notification/product.md#what-starts-a-notification), [Billing](../../billing/product.md), and [Approvals](../approvals/product.md#expiry-and-cancellation).

## Laws

1. Every repeating Schedule or Watcher interval MUST be at least 5 minutes; shorter intervals are refused naming the minimum.
2. An unchanged Watcher check MUST start no Run, use no Model, post no Message, send no Notification, and count as no failure.
3. An Automation MUST NOT overlap its own active Run; a Firing due while its earlier Run is active records as `skipped`.
4. Only the creator and the Bot's owner MAY modify, pause, resume, run now, or delete an Automation, or read a Firing's Run status, error, and output.

## Triggers

| Trigger | Configuration | Behavior |
| --- | --- | --- |
| Schedule | One-time or repeating; saves creation time zone | Starts creator's Unattended Run unless skipped |
| Watcher | Command and interval (default 15 minutes) | Checks `(stdout, exit code)` on Computer; baseline records `checked`, changes start Run with diff |

- **Computers & editing**: SSH Watchers MUST hold a `(Bot, Acting User, Computer)` command Allow rule (read-only SSH runs none); Hosted Watchers disclose Compute metering. Permitted Users edit only in Conversation; readers see metadata and outcomes, while creator and owner control lifecycle and inspect Run details.

## Firings and protections

Firings key on `(Automation, original due time)` (`Run now` uses request time under identical limits). Each records `started`, `checked`, or `skipped` (overlap, paused, miss > 24h, disabled creator, lost access, or Space/quota/Compute refusal).

| Protection | Default | Behavior |
| --- | --- | --- |
| Failure pause | 5 consecutive failures | Pauses and posts reason in Conversation |
| Active per Bot | 50 | Over-limit create changes nothing |
| Per-Run limits | 1 hour / 200 Actions | Stricter than ordinary Runs; `[limits]` overrides |
| Downtime catch-up | 24 hours | Runs latest miss in window; older record `skipped` |

One-time Automations move to `done` after finishing; Automation Runs use 30-minute default unattended expiry ([Approvals](../approvals/product.md#expiry-and-cancellation)) and Space [Runaway controls](../../space/product.md#runaway-controls).

## Gaps

- A Watcher that asks the Bot's Model to judge command output is not available.
- Automations have no event triggers from webhooks, email, or external chat services.
- Automations accept no cron or RRULE expression and have no visual workflow editor.
