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

Create a topic directory with the capability it describes. Split into `{sub-topic}/` when orthogonal subsystems earn separate loading or a file nears the size budget; avoid micro-files below ~50-line scope that scatter one concept across hops.

`design-system.md` owns UI/UX design language, visual floors, core primitives, cross-cutting patterns, and accessibility floors. It MUST link to `product.md` for behavior and `design.md` for technical boundaries, and MUST NOT become a component catalog, pixel table, or second product or technical specification.

## Vision template

Vision headings come from an optional vocabulary: **Why**, **What**, **Why this way**, **Principles**, **What this enables**, and **User stories**.

Root `VISION.md` uses **Why**, **What**, and **Principles**. A topic `VISION.md` MUST include only headings that add non-redundant rationale — typically **Why**, **Why this way**, and optional **Principles** or **User stories**. Never repeat `VISION.md`, [CONTEXT.md](../CONTEXT.md), or `product.md` across headings.

State everything positively: what a capability is not follows from what it is, and **Why this way** states reasons rather than rejected alternatives. Link to [USER-STORIES.md](USER-STORIES.md) for user stories.

## Rules

- Follow [documentation language rules](../eng/documentation-language.md).
- Write durable target state only; rewrites MUST preserve the target contract, treating requirement changes as separate product decisions.
- Layers constrain downward, never upward: `VISION.md`, then [CONTEXT.md](../CONTEXT.md), then the specs, then the code.
- Define shared terms once in [CONTEXT.md](../CONTEXT.md) and capability-specific terms in the owning spec; never use `_Avoid_` aliases from `CONTEXT.md`.
- **Value gate.** Keep only high-signal contracts an implementer or agent could otherwise get wrong: security boundaries, non-obvious invariants, edge cases, state/precedence rules, cross-module contracts, and product limits. Cut UI widget/field narration and obvious defaults.
- **Environment is a source of truth.** Never cache `clap` flags, `--help` tables, `tokens.css` values, source file inventories, Event/SQL field catalogs, env-var tables, verbatim prompt strings, or release-specific migration steps.
- **No mirroring.** `design.md` MUST NOT restate `product.md` behavior or repeat its `## Laws`, and delivery specs (`client/`, `cli/`) MUST link to owning topics instead of restating their rules. Use [vault/](vault/) as the compactness benchmark.
- **File size budget.** Target a 250-line (~18 KB) ceiling per spec file; the 350-line / 26 KB cap triggers a warning. Trim caching and mirroring before splitting.
- Keep transient material outside the repository. Durable non-contract conclusions go in Issues or pull requests.
- Do not use `docs/` as a competing product or design authority.

## What lives where

Each capability owns its contracts. Write each rule once in its owning document and link from dependent specs.

| Material | Owner |
| --- | --- |
| Observable product behavior and user-facing invariants | `product.md` |
| Technical boundaries, invariants, and the trade-offs they protect | `design.md` |
| UI/UX design language, visual floors, primitives, patterns, accessibility | `design-system.md` |
| Genuine unimplemented target-contract gaps (single-line bullets only) | `## Gaps` in the owning spec |
| Exact token values, component inventories, wire/Event/SQL schemas, CLI help | code, `tokens.css`, help, schemas |
| Concrete test cases, fixtures, tolerances, transcripts, failure injection | tests |
| Migration runbooks, non-goals, wishlists, counts, dates, rejected alternatives | Issues and pull requests |

Optional sections of a spec document:

- `## Authority` — name the owning capability and link to its dependencies.
- `## Laws` — 3–8 numbered, cross-cutting, directly testable invariants that always hold. Omit definitions, slogans, configurable defaults, and copies of `product.md` Laws inside `design.md`.
- `## Gaps` — single-line bullets (`- ...`) naming only genuine unimplemented target-contract gaps; delete the section when empty. Never place shipped features, non-goals, wishlists, subheadings, or multi-line prose here.

## Presentation

Choose the smallest form that makes the contract clear:

| Content | Form |
| --- | --- |
| Branching behavior or decision order | Non-executable, contract-level pseudocode |
| States and transitions | Mermaid state diagram |
| Interactions or data flow | Mermaid sequence or flow diagram |
| Ownership or hierarchy | Shallow text tree or Mermaid |
| Independent conditions, rules, or comparisons | Markdown table |
| Simple requirement or exception | Short sentence |

- A prose paragraph carries one rule and MUST NOT exceed three sentences or 60 words.
- A bullet carries one rule and MUST NOT exceed two sentences or 60 words.
- Target 20–25 words per sentence in normative specs; sentences MUST NOT exceed 30 words (40 in `VISION.md`, `USER-STORIES.md`, and `AGENTS.md`, excluding Markdown link URLs). Table cells MUST NOT exceed 35 words in normative specs.
- Prefer keyed bullets (`- **Key**: rule`), compact tables, pseudocode, or diagrams over long prose walls. Avoid chaining unrelated rules with nested parentheses or semicolons, and keep consecutive prose paragraphs to at most three in normative specs.
- Three or more parallel rules, conditions, or branches MUST use a table or a list; short inline noun enumerations MAY stay in one sentence.
- Diagrams, tables, and pseudocode state the contract; do not repeat them in prose.
- Make conditions, outcomes, scope, and failure effects explicit.
- Keep visuals in the owning Markdown document, with scope statements beside what they qualify.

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
