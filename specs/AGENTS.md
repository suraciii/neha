# Specification Instructions

## Structure

```text
specs/
├── VISION.md              # Product vision (optional)
├── USER-STORIES.md        # User stories
├── AGENTS.md              # This file
└── {topic}/
    ├── VISION.md          # Feature vision (optional)
    ├── product.md         # Required — product behavior
    ├── design.md          # Optional — boundaries, invariants
    ├── design-system.md   # Optional — UI/UX design
    └── {sub-topic}/       # Same shape, nested on demand
```

A specification directory is created with the capability it describes. `VISION.md` is created when the product purpose is decided.

`design-system.md` owns UI/UX design: design language, visual rules, component patterns, and accessibility design. It MUST link to `product.md` for behavior and `design.md` for technical boundaries. It MUST NOT become a second product or technical specification.

## Vision template

Vision headings come from a fixed vocabulary, so every `VISION.md` reads alike:

- **Why** — the problem and who it serves; a user story can open it.
- **What** — the thing itself, as declaratives.
- **Why this way** — the reasons for the chosen shape, and what it protects.
- **Principles** — one rule per bullet, each a test for a change.
- **What this enables** — what the shape makes possible.
- **User stories** — the concrete moments the capability serves.

The product's `VISION.md` uses Why, What, and Principles. A topic's `VISION.md` uses every heading, because a capability earns its place by a problem, a shape, what the shape unlocks, and the moments it serves.

State everything positively: what the product is not follows from what it is, and Why this way states reasons rather than the alternatives it beat.

User stories live in [USER-STORIES.md](USER-STORIES.md); a topic's User stories section links to the entries it serves.

## Rules

- Follow [documentation language rules](../eng/documentation-language.md).
- Write durable target state only.
- Rewrites MUST preserve the target contract. Treat requirement changes as separate product decisions.
- Layers constrain downward, never upward: `VISION.md`, then [CONTEXT.md](../CONTEXT.md), then the spec documents, then the code.
- Define shared domain terms in [CONTEXT.md](../CONTEXT.md). Define capability-specific concepts in the owning spec and link to shared terms.
- Keep transient material outside the repository. Durable non-contract conclusions go in the relevant Issue or pull request.
- Do not use `docs/` as a competing product or design authority.

## What lives where

Each capability directory owns its capability's contracts. A rule is written once, in its owning document, and dependent capabilities link to it.

| Material | Owner |
| --- | --- |
| Observable product behavior and invariants | `product.md` |
| Boundaries, invariants, and the trade-offs they protect | `design.md` |
| UI/UX design language, visual rules, component patterns, and accessibility design | `design-system.md` |
| Exact token values and component implementation | the client |
| Concrete cases, fixtures, tolerances, byte-identity checks, failure injection, step sequences, and evidence matrices | tests |
| Exhaustive field, option, and parameter inventories, and command transcripts | help, schemas, and code |
| Migration steps, implementation gaps, counts, dates, and rejected alternatives | Issues and pull requests |

Optional sections of a spec document:

- **Authority** — name the owning capability and link to its dependencies.
- **Laws** — state numbered, directly testable invariants that MUST always hold.
- `## Acceptance` — at most three observable outcomes.

## Presentation

Choose the smallest form that makes the target contract clear:

| Content | Form |
| --- | --- |
| Branching behavior or decision order | Non-executable, contract-level pseudocode |
| States and transitions | Mermaid state diagram |
| Interactions or data flow | Mermaid sequence or flow diagram |
| Ownership or hierarchy | Shallow text tree or Mermaid |
| Fields, independent conditions, or comparisons | Markdown table |
| Simple requirement or exception | Short sentence |

- A prose paragraph carries one rule and MUST NOT exceed three sentences or 60 words.
- A bullet carries one rule and MUST NOT exceed two sentences.
- A sentence MUST NOT exceed 40 words.
- Three or more parallel items use a table or a list, never a comma-separated sentence.
- Diagrams, tables, and pseudocode state the contract; do not repeat them in prose.
- Make conditions, outcomes, scope, and failure effects explicit.
- Keep visuals in the owning Markdown document, with scope statements and constraints beside the content they qualify.
