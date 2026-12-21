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
| [onboarding-chat.md](onboarding-chat.md) | First-run Owner setup, in-Chat Provider connect, built-in Primary Bot, 0-Bot pairing card, Chat Run & folded summary, empty-Chat `chat_suggestions` | `ui/src/pages/chat/` (`ui/src/pages/chat/ui/chat/ChatModelOnboarding.tsx`), `crates/neha-space/src/commands/bots.rs`, `crates/neha-bot/src/`, `crates/neha-space/src/commands/suggestions.rs` | [client](../../../../specs/client/README.md), [bot](../../../../specs/bot/README.md) |
| [approvals-vault.md](approvals-vault.md) | Approval cards, Questions, Rules, Vault entries & secret redaction | `ui/src/pages/vault/`, `crates/neha-bot/src/approval/`, `crates/neha-app/src/cli/{approvals,vault}.rs` | [approvals](../../../../specs/bot/approvals.md), [vault](../../../../specs/vault.md) |
| [groups-boards.md](groups-boards.md) | Groups (header **Group settings**), Threads, standalone Boards (single Bots list, no Group attach), Tasks (first-Board preselect, phone labels), Automations center entry, Subagent claim settlement | `ui/src/pages/boards/`, `ui/src/app/shell/Groups.tsx`, `crates/neha-space/src/board/`, `crates/neha-app/src/cli/board.rs` | [messaging](../../../../specs/messaging/README.md), [board](../../../../specs/messaging/board.md) |
| [attention-digest.md](attention-digest.md) | Space-wide waiting sheet over Chats, Groups, and Boards, in-place answers and retries, and the Primary Bot's one digest card | `ui/src/app/shell/BoardRequestsSheet.tsx`, `ui/src/pages/chat/ui/chat/DigestCard.tsx`, `crates/neha-space/src/commands/attention.rs` | [bot](../../../../specs/bot/README.md), [client](../../../../specs/client/README.md) |
| [settings-models-computers.md](settings-models-computers.md) | Settings sections, Providers/Models and Space model governance (review Model, Allow Personal Providers), Local/Hosted/SSH Computers (kind · sharing rows, Computer MCP settings section), People, Automations management center, live Space-policy closure (Personal Models off, Automations paused) | `ui/src/pages/settings/`, `ui/src/pages/settings/ui/ModelWorkbench.tsx`, `ui/src/pages/chat/ui/AutomationsPage.tsx`, `crates/neha-app/src/cli/{providers,computer,spaces}.rs`, `crates/neha-space/src/workers.rs` | [model-billing](../../../../specs/model-billing.md), [computer](../../../../specs/computer/README.md) |
| [computer-use-screen.md](computer-use-screen.md) | Hosted Screen and noVNC takeover, semantic browser tools and pixel loop, Local app control / DSH helper / fallback, Computer MCP and approval/taint behavior | `crates/neha-computer/src/`, `crates/neha-bot/src/run/`, `crates/neha-space/src/server/computer_socket.rs`, `ui/src/pages/chat/` | [computer](../../../../specs/computer/README.md), [approvals](../../../../specs/bot/approvals.md), [screen](../../../../docs/screen.md) |
| [backup-restore-cli.md](backup-restore-cli.md) | Offline deployment backup/verify/restore, password/authenticator reset, CLI auth | `crates/neha-app/src/cli/{deployment,connect}.rs`, `crates/neha-space/src/deployment.rs`, `scripts/e2e/smoke.mjs` | [cli](../../../../specs/client/cli.md), [space](../../../../specs/space/README.md) |
| [console.md](console.md) | Hosted Console entry, Your Spaces, conditional Invitations inbox and link joining, direct invitations, Account & security, Operator Administration, legacy paths; Local has no Console and offers link invitations only | `ui/src/pages/console/`, `ui/src/app/App.tsx`, `crates/neha/src/routing.rs`, `crates/neha-deployment/src/runtime/space_routes.rs` | [client](../../../../specs/client/README.md), [identity](../../../../specs/identity.md) |
| [channels.md](channels.md) | WeChat (ClawBot) connection, Primary Bot follow and explicit target, waiting-card batching and replies, proactive result matrix, Board Task reports, 24-hour window, Page delivery | `ui/src/pages/settings/ui/settings/ChannelsSection.tsx`, `crates/neha-app/src/cli/channel.rs`, `crates/neha-space/src/commands/channel_{api,inbound,outbound}.rs`, `crates/neha-channel/src/weixin/`, `crates/neha-space/src/page_preview.rs` | [messaging](../../../../specs/messaging/README.md), [channels](../../../../docs/channels.md) |
| [pages.md](pages.md) | Page viewer export/print/presentation/docked split, rename/delete, revocable public read-only links, streamed File uploads/downloads with Range, secure inline PDF previews | `ui/src/shared/ui/PageViewer/`, `ui/src/pages/chat/ui/ChatView.tsx`, `crates/neha-space/src/server/{files,public_pages}.rs`, `crates/neha-space/src/commands/page.rs`, `crates/neha-app/src/cli/pages.rs` | [pages](../../../../docs/pages.md), [storage](../../../../docs/storage.md) |
| [library-search.md](library-search.md) | Global Page search and typed result opening, Bot/Board Library instant search and cross-device pins, Bot `library_search` metadata tool | `ui/src/pages/search/`, `ui/src/pages/chat/{model/library.ts,model/pageOpen.ts,ui/BotLibrary.tsx}`, `ui/src/pages/boards/ui/BoardLibrary.tsx`, `crates/neha-space/src/commands/{search,page}.rs`, `crates/neha-loop/src/tools.rs`, `crates/neha-record-sql/src/store/`, `crates/neha-app/src/cli/{search,pages}.rs` | [pages](../../../../docs/pages.md), [boards](../../../../docs/boards.md), [tools](../../../../docs/tools.md) |
| [voice-input.md](voice-input.md) | Composer voice dictation (Chat/Group/Board), in-place recording strip and touch gestures, local silence interception, Blob-retaining Retry, tidy-up with Restore original, voice Model Auto/override in Settings, 25 MiB limit and usage metering | `ui/src/shared/audio/`, `ui/src/pages/chat/ui/chat/Composer.tsx`, `ui/src/pages/boards/ui/TaskDialog.tsx`, `crates/neha-space/src/server/voice.rs`, `crates/neha/src/model.rs`, `crates/neha-model-client/src/speech.rs`, `apps/desktop/src/windows.js` | [client](../../../../specs/client/README.md), [model-billing](../../../../specs/model-billing.md) |
