# Automations

[product.md](product.md) states observable Automation behavior. This page states scheduling persistence, Firing idempotency, quiet Watcher execution, and visibility boundaries.

## Authority

Owned by bot. Depends on [Space](../../space/design.md#events) for Automation Events and the Space clock, [Computer](../../computer/design.md#isolation) for Watcher command execution, and [Approvals](../approvals/design.md#auto-review-and-tainting) for verified creator prompt provenance and Watcher tainting.

## Laws

1. The Record alone holds Automation scheduling state; each Firing is keyed by `(Automation, original due time)`, and replay returns its recorded outcome.
2. Watcher checks MUST execute as quiet checks (`run.quiet`) without starting Bot work, a Model request, a Message, or Working state (and accepting no User steers).
3. Firing projections MUST strip Run status, error text, and Watcher output for any reader other than the creator and Bot owner.
4. Automation Runs MUST preserve verifiable creator prompt provenance so Auto review fails closed if the Automation is deleted or its creator cannot be verified.

## Scheduling and Firings

- **Time zone & catch-up**: Schedules evaluate in creation time zone; downtime catch-up collapses misses to the newest Firing within the catch-up window and records older misses `skipped`.
- **Idempotency & failures**: Keying Firings by `(Automation, original due time)` prevents duplicate Runs across restarts and replays. Consecutive failure counts reset on any succeeded Run and pause at threshold; `skipped` and `checked` never increment failures.

## Watcher execution

- **Quiet check dispatch**: Runs one Computer command as a quiet check (`run.quiet`), excluded from Bot work, Model calls, Messages, Working state, Notifications, and User steers; denied checks end silently.
- **Fingerprint & taint**: Compares `(stdout, exit code)` against the last check; baseline or match commits `checked`, while changes commit `started` with before/after output and exit codes. A Watcher-triggered Run's deterministic trigger command marks it tainted at start so external command output cannot bypass tainted-Run review ([Approvals](../approvals/design.md#auto-review-and-tainting)).
