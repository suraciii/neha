---
name: correct-neha
description: Turn a recurring Neha mistake class into the highest deterministic guardrail (architecture, types, static check, or test) instead of adding prose.
disable-model-invocation: true
---

# Correct Neha

Assume every future contributor is an agent that sees only the files it opened and copies the nearest pattern that compiles. Fix the codebase so the shortest path that compiles is the right one.

## Step 1: Confirm a mistake class

Check git history (`git log --grep=...`), recent PR reviews, or workaround comments. A pattern that appeared two or more times—or can silently regress a security/data boundary—is a mistake class.

## Step 2: Pick the highest enforcer on the pyramid

Climb from top (cheapest, 0 tokens, always enforced) to bottom; stop at the highest layer that works:

1. **Architecture / types**: Eliminate duplicated sources of truth, hide internal modules behind `pub(crate)`, remove dead/legacy APIs agents might copy, or make invalid states unrepresentable.
2. **Static check with fix-pointing errors**:
   - Rust crate / 3-tier `neha-space` layering / `control_plane` / `board` / `vault` / `neha_bot` isolation -> `scripts/check_arch.py` (`just check-arch`). If legacy violations exist, ratchet them in `NEHA_SPACE_UPWARD_ALLOWLIST` (new edges fail; removed edges must be deleted from the allowlist).
   - Spec / doc hygiene -> `scripts/check_specs.py` (`just check-specs`).
   - UI tokens / layout / contrast / fonts / icons -> `ui/src/{styleInvariants,styleAudit,theme,font}.test.ts`, `Icon.test.ts` (`just ui-check`).
   - Wire types -> `crates/neha-wire` (`just wire-types`).
3. **Behavioral / property / formal test**:
   - Invariants across all inputs -> workspace `proptest` suites (`just test`).
   - Concurrency / settlement interleavings -> `crates/neha-space/src/formal_models.rs` (see [verify-formal-neha](../verify-formal-neha/SKILL.md)).
   - Contract reflection -> `cli::tests` (`clap`), `neha-loop` tool tests, `apps/desktop/test/preload.test.js`.
4. **Prose (last resort only)**: Only for judgment calls no machine can check.

## Step 3: Falsify before trusting

Temporarily introduce the exact violation, run the new enforcer, and confirm it fails with a message pointing directly to the right replacement. Revert the test violation.

## Step 4: Delete redundant prose and update AGENTS.md

- Delete any duplicated prose or checklist rendered obsolete by the new enforcer (never keep prose alongside a deterministic check).
- Update the `Rule to enforcer` table in [AGENTS.md](../../../AGENTS.md#rule-to-enforcer). Once the architecture makes a mistake impossible, remove its row completely.
