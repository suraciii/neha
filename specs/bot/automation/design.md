# Automations

[product.md](product.md) states observable behavior. This page states scheduling persistence, Firing idempotency, quiet Watcher execution, and visibility boundaries.

## Authority

Owned by bot. Depends on [Space](../../space/design.md#events), [Computer](../../computer/design.md#isolation), and [Approvals](../approvals/design.md#auto-review-and-tainting).

## Laws

1. The Record alone holds Automation scheduling state; each Firing is keyed by `(Automation, original due time)`, and replay returns its recorded outcome.
2. Watcher checks MUST execute as quiet checks (`run.quiet`) without starting Bot work, a Model request, a Message, or Working state (and accepting no User steers).
3. Firing projections MUST strip Run status, error text, and Watcher output for any reader other than the creator and Bot owner.
4. Automation Runs MUST preserve verifiable creator prompt provenance so Auto review fails closed if the Automation is deleted or its creator cannot be verified.

## Scheduling and Watchers

- **Schedules**: Evaluate in creation time zone, collapsing downtime misses to the newest Firing within the catch-up window and recording older misses `skipped`. Failure counts reset on success and ignore `skipped` or `checked`.
- **Watchers**: Denied quiet checks end silently, baseline or matching `(stdout, exit code)` records `checked`, and changes start a Run with before/after diff. Deterministic Watcher trigger commands taint the Run at start ([Approvals](../approvals/design.md#auto-review-and-tainting)).
