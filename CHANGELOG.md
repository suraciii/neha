# Changelog

All notable user-facing changes, upgrade notes, and breaking changes are documented in this file and on the [GitHub Releases](https://github.com/suraciii/neha/releases) page. Chinese version: [CHANGELOG.zh-CN.md](CHANGELOG.zh-CN.md).

Neha uses calendar versioning (`YYYY.M.N` for Stable releases and `YYYY.M.N-beta.K` for Beta previews). Always back up your Space before upgrading; see [Upgrade a Space](docs/upgrading.md).

## Unreleased

### Changed

- Docker and Kubernetes can run Hosted Computers in an Operator's tools image using a separate read-only Worker binary. Before upgrading, set `NEHA_WORKER_IMAGE_ALLOWLIST` on the Supervisor if Spaces request images other than `NEHA_WORKER_IMAGE`; other overrides are now refused by default.
- Hosted Computers can archive larger working directories with S3 multipart uploads on Kubernetes and Docker. Grant the Space `s3:ListMultipartUploadParts` and `s3:AbortMultipartUpload` before upgrading. Interrupted restores can resume on stores that support byte ranges.
- Wayland Local screen viewing uses a portal screen-sharing stream when one is available and falls back to portal screenshots, closing the stream when it is idle; viewing and control remain separate portal grants.

## 2026.12.3 - 2026-12-29

This release overhauls the Desktop Companion Bar and Point-and-Chat experience, adds 24-hour temporary Bot sharing links and one-click official plugin installation, and raises the file upload limit to 100 MB.

### Highlights

- **Redesigned Desktop Companion Bar**: Split Quick Ask and Point-and-Chat into dedicated flows with Pin mode, in-bar dictation, Stop/Retry controls, Markdown replies, and remembered window position.
- **24-hour temporary Bot sharing links**: Generate shareable no-login Bot conversation links with invitation landing pages, instant template previews, and inline model switching.
- **Simpler plugins and remote MCP**: Install official plugins in one click, connect tokens smoothly, and preview and approve remote MCP URLs directly in conversation.
- **100 MB file uploads**: Upload files up to 100 MB with live progress and clear inline error feedback.
- **Inline interactive views (Labs)**: Enable in Settings → Labs so Bots can render interactive cards right inside conversations.
- **Configurable Account Credit scale**: Customize Account Credit display scale in the Deployment Catalog (including a ¥1 ≈ 100 credits preset).

### Fixes & Improvements

- **Faster, smoother Runs**: On-demand tool loading lowers context overhead, redundant local approval interruptions are removed, timeout and budget wrap-up messages are clearer, and Run traces show step counts and live coding progress.
- **Client and push reliability**: Fixed Companion Bar cross-window interference, IME input glitches, stop-request routing, and Android Push Relay fallbacks when the system KeyStore is unavailable.
- **Notifications, Memory, and security boundaries**: Fixed Mute bypasses, lingering deleted Memories, literal `NO_REPLY` leaks, DeepSeek web search conflicts with conversation tools, and remote MCP policy boundaries.
- **Self-hosting**: Batched PostgreSQL migrations for faster upgrades and improved compatibility across S3 object stores.

## 2026.12.2 - 2026-12-27

This release introduces built-in Android Push Relay notifications, a mobile Group and Thread experience, and smoother zero-config onboarding.

### Highlights

- **Built-in Android Push Relay**: Receive Android notifications via `neha-relay` push mode or a Custom Push Relay.
- **Mobile Group and Thread views**: Added mobile Group views, Thread replies, refined Space home roster actions, and layered Android Back navigation in Run details.
- **Flat Run details and View Cards**: Streamlined Run details with a shared detail sheet and View Card summaries for multi-field lookups.
- **Zero-config onboarding and provider customization**: Customize Deployment Providers, onboard invited or zero-credit Spaces automatically onto Free Deployment Models, and verify matching emails when linking external identities.

### Fixes & Improvements

- **More responsive Bot Runs**: Added pre-text steer preemption, Memory deletion tombstones, and smoother context compaction.
- **Read state and reliability**: Fixed unread count edge cases, unattended approval and wait loops, Push Relay authentication and cleanup, and invitation and Account Credit flows.

## 2026.12.1 - 2026-12-26

First stable release of Neha, bringing offline Bot template sharing, encrypted Direct Access, Telegram support, Apple Silicon desktop packages, and signed release manifests.

### Highlights

- **Offline Bot template sharing (`.neha-bot`)**: Export and import Bot templates with credential scanning and preview before import.
- **Encrypted Direct Access**: End-to-end encrypted Direct Access for Android and Desktop clients, with optional self-hosted P2P relay support.
- **Telegram channel and Android push**: Added Telegram alongside WeChat with inline approval buttons and isolated 1:1 Chats, plus UnifiedPush notifications on Android.
- **Experimental Labs settings**: Added optional Labs toggles for real-time voice conversations and local desktop app control.
- **Apple Silicon installer and signed manifests**: Shipped `Neha-<version>-mac-arm64.dmg` and signed release manifests (`manifest.json` + `manifest.json.sig`) for `neha downloads sync` and verified Local Computer updates.
