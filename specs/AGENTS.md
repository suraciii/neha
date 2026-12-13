# Specification rules

`specs/` holds Neha's **human-ratified, slow-variable context**: product vision, user stories, domain positioning, key design trade-offs, design taste, and enduring principles that code cannot derive on its own.

The domain model and ubiquitous language live in [CONTEXT.md](../CONTEXT.md); engineering practices live in [eng/](../eng/).

## What belongs here (slow variables vs fast variables)

Apply one test before writing anything in `specs/`:

> If the code were rewritten six months from now, would this human-confirmed decision still hold?

| Keep in `specs/` (slow, human-ratified) | Keep out of `specs/` (fast, code-owned) |
| --- | --- |
| User stories, target audiences, and product positioning | Micro-UX details (button placement, shortcuts, debounce timers, copy) |
| Key design trade-offs ("why A instead of B") and explicit non-goals | HTTP routes, IPC tables, CLI flags, SQL columns, struct/field names |
| Enduring domain principles, boundaries, and Neha-specific taste | Protocol/channel/schema version numbers, byte limits, timeouts, host file paths |
| Honest top-level unimplemented `## Gaps` | Implementation behavior already proven by code, types, and tests |

- **Default PRs do not touch `specs/`.** Ordinary feature work, bug fixes, UI tweaks, threshold adjustments, and edge cases belong in code, tests (Enforcers), and [.agents/skills/verify-neha/](../.agents/skills/verify-neha/SKILL.md).
- **Edit `specs/` only when a human decision changes**—a shift in user stories, domain positioning, major trade-offs, enduring principles, taste, or top-level `## Gaps`—and highlight the spec diff explicitly in the PR for human confirmation.
- **Push repeatable checks up the pyramid.** If a rule can be enforced by types, `scripts/check_arch.py`, `just ui-check`, `just wire-types`, `proptest`, or `formal_models.rs`, enforce it in code and do not duplicate it here (see [AGENTS.md](../AGENTS.md#rule-to-enforcer)).

## Hierarchy and structure

- **L0 (system-wide anchors)**: [CONTEXT.md](../CONTEXT.md) (domain model and shared terms), [VISION.md](VISION.md) (product vision and global principles), [USER-STORIES.md](USER-STORIES.md) (concrete user moments).
- **L1 (domain charters)**: One concise file per bounded context (`<domain>.md` or `<domain>/README.md`).
- **L2 (isolated sub-domains)**: Separate single file ONLY when a sub-domain has its own trust boundary, shell, or distinct product shape (`approvals`, `cluster`, `worker`, `board`, `design-system`, `desktop`, `android`, `cli`). Never split one topic into parallel `product.md` and `design.md` files.

Each L1/L2 charter uses the same compact skeleton (length limits, file budgets, code-cache checks, and `## Gaps` formatting are enforced by `scripts/check_specs.py --strict`):

1. `## Why` — why the domain exists and what problem it solves.
2. `## Why this way` — key product and architectural trade-offs.
3. `## Principles` — enduring, Neha-specific principles and boundaries (cut any sentence that could be copied unchanged into another project).
4. Optional `## Non-goals` and `## Gaps` (single-line bullets; omit when empty).
5. `## User stories` — links to the stories in [USER-STORIES.md](USER-STORIES.md) this domain serves.

## Topic index

Read only the owning domain (and its L2 child if applicable); follow links only when crossing a boundary.

| Level | Topic | File |
| --- | --- | --- |
| L0 | Product vision and global principles | [VISION.md](VISION.md) |
| L0 | Concrete user stories | [USER-STORIES.md](USER-STORIES.md) |
| L1 | Space and Control Plane | [space/README.md](space/README.md) |
| L2 | Space · Cluster topology | [space/cluster.md](space/cluster.md) |
| L1 | Identity and access | [identity.md](identity.md) |
| L1 | Vault credentials | [vault.md](vault.md) |
| L1 | Bot (Memory, Subagent, Automation) | [bot/README.md](bot/README.md) |
| L2 | Bot · Approvals and tainting | [bot/approvals.md](bot/approvals.md) |
| L1 | Computer (Local, Hosted, SSH, Screen) | [computer/README.md](computer/README.md) |
| L2 | Computer · Hosted Worker | [computer/worker.md](computer/worker.md) |
| L1 | Messaging (Chat, Group, Notification, Channel) | [messaging/README.md](messaging/README.md) |
| L2 | Messaging · Board and Tasks | [messaging/board.md](messaging/board.md) |
| L1 | Plugin (MCP, Skills, Library) | [plugin.md](plugin.md) |
| L1 | Model and Billing | [model-billing.md](model-billing.md) |
| L1 | Client · Web | [client/README.md](client/README.md) |
| L2 | Client · Design system | [client/design-system.md](client/design-system.md) |
| L2 | Client · Desktop (Electron) | [client/desktop.md](client/desktop.md) |
| L2 | Client · Android | [client/android.md](client/android.md) |
| L2 | Client · CLI | [client/cli.md](client/cli.md) |
