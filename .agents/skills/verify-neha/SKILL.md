---
name: verify-neha
description: Verify Neha changes against a real local `neha` binary and `ui/dist` using `control-neha.mjs` and the feature map under `features/`. Use when proving end-to-end behavior, reproducing UI/CLI/HTTP bugs, or refreshing feature docs after drift.
---

# Verify Neha

Drive a real `neha` binary and bundled `ui/dist` against a disposable `NEHA_HOME` outside the repository. Never fake a browser check when Playwright is missing; report the exact mode run (`--browser` or `--server-only`) and environment limits.

## Doctor

Probe local toolchain, binary, `ui/dist`, and Playwright readiness without starting processes:

```bash
node .agents/skills/verify-neha/control-neha.mjs doctor
```

Build missing artifacts before launching:

- Binary + UI together: `just build` (or `pnpm --dir ui run build` + `cargo build --locked --profile release-fast -p neha-app --bin neha`).
- Browser mode (`--browser`): `pnpm --dir scripts/e2e install --frozen-lockfile`.

## Launch

Start an isolated `neha serve` (and optional local mock OpenAI model) storing state outside the repo:

```bash
STATE=/tmp/neha-verify-state.json
node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
```

`launch` waits for the printed browser origin and HTTP 200 on `/api/host/config` before returning JSON containing `pid`, `mockPid`, `origin`, `setupUrl`, `mockUrl`, and `home`.

A Hosted Deployment needs PostgreSQL. Pass `--hosted single|multi` with an explicit `--port`; `launch` starts a disposable PostgreSQL container on an ephemeral loopback port unless `NEHA_DATABASE_URL` names one (Docker required). `setup-owner --username owner@example.test` posts the email a Hosted Account uses. `create-space --name Work --address work` adds a second Space to a multi-Space run.

## Drive

1. Read [features/README.md](features/README.md) and open only the feature file matching the change.
2. Complete Owner setup if driving HTTP/CLI flows directly:
   ```bash
   node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"
   ```
3. Run the managed `neha` binary against the isolated home:
   ```bash
   node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- --version
   ```
4. For browser flows, drive controls by ARIA role/name or stable form field `name` attributes, never screen coordinates. For the full release-gate browser walkthrough (onboarding, `/v1` probe, first Chat, restart, backup/restore), run `just smoke-browser` or `node scripts/e2e/smoke.mjs`.
5. For PRs that add or redesign UI views, forms, or toolbars, verify the changed surface in a real browser across desktop (`1440px`) and phone (`390px`, plus `320px` for dense forms/rows) in both light and dark themes — checking for horizontal overflow, clipped inputs, cramped titles, and mobile touch-target floors — and record the evidence in the PR's `Verification` artifact.

## Evidence

Save all proof files (`proof.json`, screenshots, command logs) in a directory outside the repository:

```bash
EVIDENCE=/tmp/neha-verify-evidence
node .agents/skills/verify-neha/control-neha.mjs smoke --state "$STATE" --evidence-dir "$EVIDENCE" --server-only
# Or when Playwright is installed:
node .agents/skills/verify-neha/control-neha.mjs smoke --state "$STATE" --evidence-dir "$EVIDENCE" --browser
```

`control-neha.mjs` refuses any `--state`, `--home`, or `--evidence-dir` path inside the repository. Record the exact mode, checked URLs/commands, and observed artifact paths in your report.

When a PR meets the PR Artifacts rule in [AGENTS.md](../../../AGENTS.md#verification) and `gh pr-artifact` is available and authorized, publish the verification summary and any captured screenshots from `$EVIDENCE` (using the `gh-pr-artifact` skill when installed).

## Cleanup

Stop only the PIDs recorded in `--state` and delete the disposable `NEHA_HOME` and state file. `teardown` never deletes `--evidence-dir` and never calls `pkill`/`killall`:

```bash
node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

## Maintain (anti-drift loop)

When UI routes, labels, CLI subcommands, or HTTP contracts change:

1. Audit each file in [features/](features/README.md) against current source (`ui/src/app/model/route.ts`, `ui/src/pages/`, `crates/neha-app/src/cli/`).
2. Re-run `control-neha.mjs` live against a freshly built binary to prove every updated command works.
3. Update drifted feature docs in the same PR; never weaken a check or edit a feature doc to mask a real product regression.
