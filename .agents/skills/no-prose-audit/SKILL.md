---
name: no-prose-audit
description: Audit Neha specs, governance docs, and skills to delete code-mirrored text debt, push checkable rules into code/tests, and verify impact with blinded ablation.
disable-model-invocation: true
---

# No-Prose Audit

Specs and governance docs are paid on every cold read. Keep only information a machine cannot derive from code, types, and tests.

## Step 1: Classify every claim (not whole files)

Inspect each claim in the target Markdown file and assign one of three buckets:

1. **Bucket 1 — Restates code, types, schemas, routes, flags, or existing lints**: Delete immediately. Examples: `/api/...` route tables, `clap` flag catalogs, IPC method tables, SQL column lists, raw `px` token tables.
2. **Bucket 2 — Mechanically checkable rule currently enforced only by prose**: Implement a deterministic check (`scripts/check_arch.py`, `proptest`, reflection test, AST test), prove it fails on a real violation, then delete the prose. Never leave duplicate prose beside its enforcer.
3. **Bucket 3 — Irreducible judgment, product taste, security/trust boundary, cross-domain tradeoff, or honest `## Gaps`**: Keep concise, scannable, and strictly under [specs/AGENTS.md](../../../specs/AGENTS.md) budgets. Never delete a security or runtime invariant before its code enforcer exists.

## Step 2: Run deterministic doc gates

```bash
PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_check_specs.py
PYTHONDONTWRITEBYTECODE=1 python3 scripts/check_specs.py --strict --all
```

Confirm zero errors and zero presentation/term warnings.

## Step 3: Validate big trims with blinded ablation (outside the repo)

When removing or reshaping major guidance, prove the change helps rather than hurts:

1. Create clean detached worktrees outside the repository (for example under `/tmp/`) at the baseline SHA (Arm A) and candidate SHA (Arm B). Never put `eval`, `ablation`, `judge`, or `candidate` in directory names, branch names, or prompts.
2. Run 2–3 representative real tasks (backend security/invariant + frontend/contract) with fresh subagents on both arms using identical real-user prompts.
3. Inspect the raw subagent transcripts directly (never self-reports): measure files actually opened, doc bytes loaded, whether deterministic enforcers (`check_arch`, `proptest`, `verify-neha`) were discovered and used, and task pass/blocker counts.
4. Keep larger prose only when it measurably improves outcomes with zero regressions; otherwise prune it.
