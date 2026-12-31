# Changelog

All notable user-facing changes, upgrade notes, and breaking changes are documented in this file and on the [GitHub Releases](https://github.com/suraciii/neha/releases) page. Chinese version: [CHANGELOG.zh-CN.md](CHANGELOG.zh-CN.md).

Neha uses calendar versioning (`YYYY.M.N` for Stable releases and `YYYY.M.N-beta.K` for Beta previews). Always back up your Space before upgrading; see [Upgrade a Space](docs/upgrading.md).

## Unreleased

## 2027.1.0 - 2027-01-01

This release lets Bots schedule a one-shot follow-up for themselves, shows whether in-progress Tasks are actually running, and brings faster approvals, a Run context breakdown, and steadier chats and channels.

### Highlights

- **Scheduled follow-ups (`schedule_wake`)**: When waiting on external work like CI or a deploy, a Bot can schedule one follow-up 30 seconds to 1 hour out and end its turn instead of idling or creating an Automation; a status bar above the composer can cancel it.
- **Live Task activity**: Threads, Boards, and All Tasks show whether an in-progress Task is running, has failed, or is not running, with an on-demand Not running filter and one shared set of Task states, menus, and state history.
- **Faster approvals**: Settings → Approvals is reorganized around approval mode, My computers, custom preferences, and saved permissions; Auto review uses the cheapest reasoning setting, defaults to a 20-second timeout, and names its real source.
- **Run context breakdown**: Run details adds a collapsible Current context view splitting usage across fixed instructions and tools, Memory, conversation and attachments, and action results, also available via `neha run context <run-id>`.
- **More autonomous Automations and Subagents**: Clean Schedule Automations can start background processes and write Notes in personal containers, while parallel Subagents warm up behind one leader and shrink their quota when rate-limited.

### Fixes & Improvements

- **Chat and navigation**: Fixed stale "Working" indicators after missed events, restored Run timers starting from zero, overlays that wedged or stacked, and phone Thread composer and plugin details issues.
- **Channels and offline**: Channels show interrupted status honestly and recover on refresh when tokens are unreadable; standalone PostgreSQL deployments without `NEHA_KEK` keep polling channels.
- **Security and stability**: Unified Origin validation, tightened Android external links and Desktop IPC sender checks, and fixed a Group Thread ACL race, realtime voice backpressure, and leftover fields when replacing a Vault card.

## 2026.12.5 - 2026-12-31

This release upgrades Group Threads, Boards, and Task lifecycle tracking, overhauls Computer Use safety and usability, makes switching and weak-network chat noticeably smoother, and adds longer-running subagents, Webhook automations, and Deepgram Flux transcription.

### Highlights

- **Redesigned Group Threads, Boards, and honest Task lifecycle**: Refreshed Group Thread and Board reading views with Tasks defaulting to in-progress, explicit completion actions, a state-history timeline, in-place title refinement, last-message Thread sorting, and source-Thread context on approval cards.
- **Safer, clearer Computer Use**: Added per-app consent with plain intent summaries, credential-app protection, in-memory window previews, active-user yield handling, and in-chat OS permission guidance, plus per-Computer background process caps and automatic workspace spilling for oversized shell outputs.
- **Instant switching and weak-network resilience**: Added conversation, Group Thread, and Board snapshot caching for near-instant switching alongside smoother weak-network loading, clearer offline and credit states, and clickable links in GenUI widgets.
- **Long-running subagents and Webhook automations**: Lifted subagent autonomous budgets to 24 hours / 1,000 actions with graceful wrap-up, added authenticated Webhook triggers for Automations, and enabled hot-reloading Space concurrency limits without restarts.
- **Vault public/secret field grading and safer form fill**: Vault credentials now separate public fields from secret fields with explicit HTTP fill approval guards and clearer credential/login retry guidance.
- **Deepgram Flux transcription and coding-agent transcripts**: Added Deepgram Flux streaming speech-to-text, incremental native coding-agent transcript reading with historical backfill, and in-run continuation when long Bot prose is truncated.

### Fixes & Improvements

- **Voice and screen-control reliability**: Fixed Voice V2 barge-in races, dictation error copy, companion voice recovery, Android audio handling, and Xvnc screen takeover recovery.
- **Bot memory and approval guardrails**: Restricted Bot memory writes to user-initiated runs and factual notes, blocked cross-Thread "allow all" approvals, and surfaced clearer failed-review details.
- **Desktop Nightly updates and decoupled CDN distribution**: Added optional standalone CDN mirroring for official releases, zero-rebuild draft release promotion, Desktop Nightly auto-update feed support, and `just nightly-download` for non-release artifacts.
- **Cross-stack stability**: Fixed Webhook queue wedging, stale chat cache eviction on access loss, WebSocket/compaction races, and Relay Compose naming collisions.

## 2026.12.4 - 2026-12-30

This release overhauls live voice (Companion Bar calls, new voice providers, and voice screen control), adds Local app control, streamlines Group views with inline entity references, and introduces automatic Local Space backup recovery on Desktop.

### Upgrade Notes

- **Data consistency protection**: A Space now verifies saved state against recorded history on startup and refuses to open if inconsistent instead of clearing data or replaying from scratch. The Desktop app automatically backs up Local Spaces before updating; for server or CLI deployments, back up with `neha deployment backup` (or your PostgreSQL backup) before upgrading.
- **Hosted Computer operator settings (Docker / Kubernetes)**: Set `NEHA_WORKER_IMAGE_ALLOWLIST` on the Supervisor before upgrading if Spaces request images other than `NEHA_WORKER_IMAGE` (other overrides are now refused by default), and grant the Space `s3:ListMultipartUploadParts` and `s3:AbortMultipartUpload` for S3 multipart workspace archiving.

### Highlights

- **Upgraded live voice**: Start live voice calls directly from the Desktop Companion Bar with OpenAI Realtime, Qwen-Omni, Deepgram Nova, Cartesia, and CosyVoice support, plus barge-in steering, hold-to-talk, microphone selection, background call keep-alive with tray/Android hang-up, and voice screen control.
- **Local app control and Wayland capture**: Inspect and control native desktop apps on granted Local Computers, with streaming Wayland capture and portal screenshot fallback on Linux.
- **Streamlined Group views and inline entity links**: Simplified Groups into Chat, Threads, and Board views, added inline internal entity references in conversation, and upgraded interactive widget styling.
- **Local Space recovery and Web Push setup**: Recover a Desktop Local Space from automatic backups if it fails to open, and follow guided PWA and Web Push opt-in on Web.
- **Faster long conversations and Hosted Workspaces**: Added background pre-compaction with lighter history recall, plus custom operator tools images, multipart streaming workspace archives, resumable restores, and cache-skipping for faster Hosted Computer wakes.

### Fixes & Improvements

- **Client and voice reliability**: Fixed Windows floating-orb clicks and Point-and-Chat crop alignment, microphone unplug and sticky Companion Bar voice state, and Desktop/Android background call edge cases.
- **Performance and storage**: Removed runtime replay in favor of canonical tables and reduced live Run and session read/write overhead.
- **Security boundaries and dependencies**: Hardened ControlPlane isolation, Local app control gates, and background wake lineage, and updated `zbus` to resolve `RUSTSEC-2026-0740`.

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
