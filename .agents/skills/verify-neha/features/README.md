# Neha Feature Map

Index of live-verifiable Neha features and their code entry points. Read only the feature file that matches your task.

## Baseline prerequisites

- Built `neha` binary (`target/release-fast/neha`, `target/release/neha`, or `target/debug/neha` — auto-detected via `CARGO_TARGET_DIR` or `--binary`).
- Built browser bundle (`ui/dist/index.html` via `pnpm --dir ui run build`).
- Isolated state and evidence paths outside the repository (for example under `/tmp/` or the agent scratch directory).
- For browser checks (`--browser` or `just smoke-browser`): `pnpm --dir scripts/e2e install --frozen-lockfile`. Missing Playwright fails `--browser` loudly; never silently degrade a browser test to `--server-only`.

## Driver conventions

- Use `node .agents/skills/verify-neha/control-neha.mjs <doctor|launch|setup-owner|cli|smoke|teardown>`.
- Every subcommand outputs structured JSON on stdout and exits non-zero on failure.
- Prefer real ARIA roles/labels (`getByRole`, `input[name=...]`, `textarea[name="message"]`) and real `neha` CLI commands over internal HTTP shortcuts unless specifically testing an HTTP boundary.

## Evidence standard

Every live verification run leaves a durable `proof.json` (plus screenshots when `--browser` runs) outside the repository before `teardown` runs. Cite the exact proof mode (`--browser` vs `--server-only`) and any missing prerequisites honestly.

## Features

| Feature | Covers | Primary code entry points | Spec contract |
| --- | --- | --- | --- |
| [onboarding-chat.md](onboarding-chat.md) | First-run Owner setup, Provider connect, first Bot, Chat Run & folded summary | `ui/src/pages/setup/`, `ui/src/pages/chat/`, `crates/neha-space/src/bot/` | [client/product.md](../../../../specs/client/product.md), [bot/product.md](../../../../specs/bot/product.md) |
| [approvals-vault.md](approvals-vault.md) | Approval cards, Questions, Rules, Vault entries & secret redaction | `ui/src/pages/vault/`, `crates/neha-space/src/bot/approval/`, `crates/neha-app/src/cli/{approvals,vault}.rs` | [bot/approvals/product.md](../../../../specs/bot/approvals/product.md), [vault/product.md](../../../../specs/vault/product.md) |
| [groups-boards.md](groups-boards.md) | Groups, Threads, Boards, Tasks, Subagent claim settlement | `ui/src/pages/boards/`, `ui/src/app/shell/Groups.tsx`, `crates/neha-space/src/board/`, `crates/neha-app/src/cli/board.rs` | [messaging/group/product.md](../../../../specs/messaging/group/product.md), [board/product.md](../../../../specs/board/product.md) |
| [settings-models-computers.md](settings-models-computers.md) | Settings sections, Providers/Models, Local/Hosted/SSH Computers, People | `ui/src/pages/settings/`, `crates/neha-app/src/cli/{providers,computer}.rs`, `crates/neha-space/src/workers.rs` | [model/product.md](../../../../specs/model/product.md), [computer/product.md](../../../../specs/computer/product.md) |
| [backup-restore-cli.md](backup-restore-cli.md) | Offline deployment backup/verify/restore, password/authenticator reset, CLI auth | `crates/neha-app/src/cli/{deployment,connect}.rs`, `crates/neha-space/src/deployment.rs`, `scripts/e2e/smoke.mjs` | [cli/product.md](../../../../specs/cli/product.md), [space/product.md](../../../../specs/space/product.md) |
