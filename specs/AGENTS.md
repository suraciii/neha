# Specification Instructions

## Structure

```text
specs/
├── VISION.md              # Product vision (optional)
├── USER-STORIES.md        # User stories
├── AGENTS.md              # This file and topic index
└── {topic}/
    ├── VISION.md          # Topic vision (optional)
    ├── product.md         # Required — observable product behavior
    ├── design.md          # Optional — boundaries, invariants, trade-offs
    ├── design-system.md   # Optional — UI/UX design language and floors
    └── {sub-topic}/       # Same shape, nested for progressive disclosure
```

Create a topic directory with the capability it describes. Split into `{sub-topic}/` when orthogonal subsystems earn separate loading or a file approaches the size cap; avoid micro-files that scatter one concept across hops.

`design-system.md` owns UI/UX design language, visual taste, control semantics, cross-cutting patterns, and accessibility principles. It MUST link to `product.md` for behavior and `design.md` for technical boundaries, and MUST NOT cache token values, pixel tables, or component catalogs.

## Vision template

Vision headings come from an optional vocabulary: **Why**, **What**, **Why this way**, **Principles**, **What this enables**, and **User stories**.

Root `VISION.md` uses **Why**, **What**, and **Principles**. A topic `VISION.md` MUST include only headings that add non-redundant rationale — typically **Why**, **Why this way**, and optional **Principles** or **User stories**. Never repeat `VISION.md`, [CONTEXT.md](../CONTEXT.md), or `product.md`.

State everything positively: what a capability is not follows from what it is, and **Why this way** states reasons rather than rejected alternatives. Link to [USER-STORIES.md](USER-STORIES.md) for user stories.

## Rules

- Follow [documentation language rules](../eng/documentation-language.md).
- **Push checks up the pyramid.** If a rule can be enforced deterministically by types, lint, `scripts/check_arch.py`, generated wire contracts, or property/contract tests, enforce it in code and delete the duplicated prose, table, or pseudocode. Never delete a security or runtime invariant before its enforcer passes CI.
- **Value gate.** Keep only high-signal contracts an implementer or agent could otherwise get wrong: security and trust boundaries, non-obvious behavioral invariants, state precedence, cross-module ownership, product limits, and genuine `## Gaps`. Cut UI widget narration, obvious defaults, and generic sentences that could apply to any project.
- **Environment is a source of truth.** Never cache `/api/...` route tables, preload IPC method lists, `clap` flag/env tables, raw pixel values, `tokens.css` values, source file inventories, Event/SQL/struct field catalogs, built-in tool/server inventories, hardcoded `PROTOCOL_VERSION`/`SCHEMA_VERSION` digits, or verbatim prompt strings.
- **No mirroring.** `design.md` MUST NOT restate `product.md` behavior or repeat its `## Laws`. Delivery specs (`client/`, `cli/`) MUST link to owning topics instead of restating their rules.
- **Durable target state only.** Layers constrain downward: `VISION.md` -> [CONTEXT.md](../CONTEXT.md) -> `specs/` -> code. Rewrites MUST preserve target contracts; treat requirement changes as separate product decisions.
- **Single term authority.** Define shared terms once in [CONTEXT.md](../CONTEXT.md) and capability-specific terms in the owning spec; never use `_Avoid_` aliases from `CONTEXT.md`.
- **Enforced presentation limits.** `scripts/check_specs.py --strict` enforces file size, sentence/paragraph/bullet/table-cell length, modal casing, link/anchor validity, domain terms, and anti-code-cache rules. Trim caching and mirroring before splitting a file.
- Keep transient material outside the repository and do not use `docs/` as a competing product or design authority.

## What lives where

Write each rule once in its owning document and link from dependent specs.

| Material | Owner |
| --- | --- |
| Observable product behavior and user-facing invariants | `product.md` |
| Technical boundaries, invariants, and trade-offs | `design.md` |
| UI/UX design language, taste, control semantics, accessibility principles | `design-system.md` |
| Genuine unimplemented target-contract gaps (single-line bullets only) | `## Gaps` in the owning spec |
| Routes, preload bridges, token values, wire/Event/SQL schemas, CLI help | code, `tokens.css`, `--help`, schemas |
| Concrete test cases, property/contract assertions, failure injection | tests (`just ci`) |
| Migration runbooks, non-goals, wishlists, counts, dates, rejected alternatives | Issues and pull requests |

Optional sections of a spec document:

- `## Authority` — name the owning capability and link to its dependencies.
- `## Laws` — 3–8 numbered, cross-cutting, directly testable invariants that always hold. Omit definitions, slogans, configurable defaults, and copies of `product.md` Laws inside `design.md`.
- `## Gaps` — single-line bullets (`- ...`) naming only genuine unimplemented target-contract gaps; delete the section when empty.

## Presentation

Choose the smallest form that makes the contract clear:

| Content | Form |
| --- | --- |
| Branching behavior or decision order | Compact rule list or non-executable contract pseudocode |
| States and transitions | Mermaid state diagram |
| Interactions or data flow | Mermaid sequence or flow diagram |
| Ownership or hierarchy | Shallow text tree or Mermaid |
| Independent conditions, rules, or comparisons | Markdown table |
| Simple requirement or exception | Short sentence |

- Prefer keyed bullets (`- **Key**: rule`), compact tables, or diagrams over long prose walls.
- Diagrams, tables, and pseudocode state the contract; do not repeat them in prose.
- Make conditions, outcomes, scope, and failure effects explicit.

## Topic index

Read only the owning topic or sub-topic for the task; follow links only when crossing a boundary.

| Topic | Behavior | Boundaries and design |
| --- | --- | --- |
| Space | [product](space/product.md) | [design](space/design.md), [cluster](space/cluster/design.md) |
| Bot | [product](bot/product.md) | [design](bot/design.md) |
| Bot · Approvals | [product](bot/approvals/product.md) | [design](bot/approvals/design.md) |
| Bot · Memory | [product](bot/memory/product.md) | [design](bot/memory/design.md) |
| Bot · Subagent | [product](bot/subagent/product.md) | [design](bot/subagent/design.md) |
| Bot · Automation | [product](bot/automation/product.md) | [design](bot/automation/design.md) |
| Computer | [product](computer/product.md) | [design](computer/design.md), [worker](computer/worker/design.md) |
| Messaging | [product](messaging/product.md) | |
| Messaging · Group | [product](messaging/group/product.md) | [design](messaging/group/design.md) |
| Messaging · Notification | [product](messaging/notification/product.md) | |
| Channel | [product](channel/product.md) | [design](channel/design.md) |
| Board | [product](board/product.md) | [design](board/design.md) |
| Library | [product](library/product.md) | |
| Identity | [product](identity/product.md) | [design](identity/design.md) |
| Vault | [product](vault/product.md) | [design](vault/design.md) |
| Plugin | [product](plugin/product.md) | [design](plugin/design.md) |
| Model | [product](model/product.md) | [design](model/design.md) |
| Billing | [product](billing/product.md) | [design](billing/design.md) |
| CLI | [product](cli/product.md) | [design](cli/design.md) |
| Client · Web | [product](client/product.md) | [design](client/design.md), [design system](client/design-system.md) |
| Client · Desktop | [product](client/desktop/product.md) | [design](client/desktop/design.md) |
| Client · Android | [product](client/android/product.md) | [design](client/android/design.md) |
