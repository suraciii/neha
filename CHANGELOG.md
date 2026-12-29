# Changelog

All notable user-facing changes, upgrade notes, and breaking changes are documented in this file and on the [GitHub Releases](https://github.com/suraciii/neha/releases) page.

Neha uses calendar versioning (`YYYY.M.N` for Stable releases and `YYYY.M.N-beta.K` for Beta previews). Always back up your Space before upgrading; see [Upgrade a Space](docs/upgrading.md).

## Unreleased

### Changed

- Wayland Local screen viewing uses a portal screen-sharing stream when one is available and falls back to portal screenshots, closing the stream when it is idle; viewing and control remain separate portal grants.

## 2026.12.3 - 2026-12-29

### Added

- Decoupled Desktop Quick Ask and Point-and-Chat workflows with Pin mode, drag probing, SVG cutout scrim, Markdown replies, in-bar dictation, Stop/Retry controls, auto-growing input, and bar position persistence.
- Inline interactive views (`present_widget`) gated behind the user Labs flag, with hardened widget host bridges.
- 24-hour temporary Bot sharing links, Bot invitation landing pages, inline model switching, and instant template preview.
- 100 MB file upload limit with inline error reporting and upload progress across Web and Desktop clients.
- Streamlined plugin discovery, one-click official plugin installation, token connection, remote MCP URL preview and approval from conversation, and on-demand tool disclosure with a KV-cache frozen tool window and deferred MCP routing.
- Configurable Account Credit display scale in the Deployment Catalog (including a preset for ¥1 ≈ 100 credits).
- Run trace step counts, live process summaries, graceful budget wrap-up with clearer timeout messaging, and live coding-conversation progress.

### Changed

- Eliminated redundant local approval loops and narrowed process-wake taint propagation across Runs and Automations.
- Batched PostgreSQL migrations and DDL queries with an expanded convergence fast path, and replaced S3 conditional-write fallbacks with stat-then-put blob writes.

### Fixed

- Enforced MCP discovery, web search, ToolWindow, Task taint, Automation Computer reset, and UI policy boundaries, and isolated DeepSeek native search from conversation tools.
- Hardened Companion Bar window isolation, `stopRun` routing by request ID, IME/dictation/bar-bounds recovery, overlapping send/download handling, and Android KeyStore unavailability fallbacks for Push Relay.
- Fixed Read Watermark cap fallbacks, Memory tombstone deletion and backfill cascades, temporary Bot link permit lifetimes, Host billing lock ordering, Push Relay maintenance lock contention, and `NO_REPLY` leakage.
- Resolved notification Bot identity and Mute bypass edge cases, large-file read bounds, streaming downloads, rolling-upgrade schema compatibility, and historical consent readability.

## 2026.12.2 - 2026-12-27

### Added

- Built-in Push Relay notifications for Android, including `neha-relay` push mode and Custom Push Relay configuration.
- Mobile Group view, Thread experience, refined Space home roster layout with long-press actions, and Android Back navigation for Run details.
- Flat Run details list with a shared detail sheet and View Card summaries for multi-field lookups.
- Full Deployment Provider customization, zero-config invited Space onboarding, zero-credit onboarding with automatic fallback to Free Deployment Models, and matching-email verification when linking external identities.
- Pre-Text Steer preemption, memory tombstones, deliverable hygiene, and compaction/batching improvements for Bot Runs.

### Fixed

- Persisted read watermarks, batched read-state SQL queries, and unread lifecycle edge cases.
- Unattended approval and wait loop guards, shell coding-agent command unwrapping, Run detail sheet history unwinding, Account Credit UX, and Space and Account invitation flows.
- Push Relay authentication, revocation, garbage collection, and Android client reliability.

## 2026.12.1 - 2026-12-26

### Added

- Offline Bot template sharing and import (`.neha-bot`) with credential scanning and preview before import.
- Encrypted Direct Access for Android and Desktop clients, including optional self-hosted P2P relay support.
- Telegram chat channel support alongside WeChat (ClawBot), with inline approval buttons and one-to-one Chat isolation.
- UnifiedPush native push notifications for the Android app.
- Optional experimental features in Settings (`voice_realtime` for 1:1 real-time voice conversations and `local_app_control` for native desktop app inspection and control).
- Apple Silicon (`arm64`) macOS desktop release package (`Neha-<version>-mac-arm64.dmg`) and signed release manifests (`manifest.json` + `manifest.json.sig`) supporting `neha downloads sync` and verified Local Computer updates.

### Changed

- Streamlined user-facing product documentation to focus on published releases, remove transient development notes, and add automated documentation hygiene checks.
