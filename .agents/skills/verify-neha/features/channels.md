# Chat Channels

## Sub-features

- `wechat-connection`: Binds one WeChat (ClawBot) account to a User from Settings → Channels (消息通道; `section: "channels"`) or `neha channel connect wechat`, covering QR login, the 24-hour push window, sync mode, rescan, and disconnect. `neha channel list` and `neha channel status` report the connection.
- `primary-bot-target`: The connection follows the User's built-in Primary Bot by default. Every Member has exactly one Primary Bot that cannot be deleted, switched, or shared one-to-one, so the followed target is stable; an explicit target is set or cleared from the CLI (`neha channel target wechat <bot>` or `--follow`). Naming the current Primary Bot stores following. On startup, a pre-release target equal to the current Primary Bot is cleared to following; an old explicit target that no longer equals the Primary Bot stays explicit and can be restored with **恢复跟随主 Bot** or `--follow`. Settings shows the addressee read-only, with **恢复跟随主 Bot** only for an explicit target. **当前对话对象：你的主 Bot** (`Talking to: your Primary Bot`) remains only as an extreme legacy fallback for the one 0-Bot state: a non-Owner Member of a Local Space without a Hosted Computer before pairing a computer.
- `waiting-cards`: Approval, Question, Credential, and Control request cards reach WeChat. Board/Group Approval and Question cards the User may answer arrive with `[看板名 · 任务标题]` / `[群名 · 主题]` prefixes and tags (`#A<n>`, `#Q<8 hex>`); cards that pass the delivery rules within four seconds are batched; replies, `全部允许`, `/status`, `/stop`, and `/help` are handled in `crates/neha-space/src/commands/channel_inbound.rs`.
- `results-and-pages`: Smart vs WeChat-only delivery matrix, Board Task finish/fail batching over 60–90 seconds (reopened Tasks report each terminal transition; while the desktop views that Board the batch is suppressed), the 24-hour window and near-expiry reminder (smart sync only, mute-aware, creator-owned work, once per window per process), and Page Card delivery as a public link, a desktop preview image, or a fallback notice. Page access is rechecked before delivery; a preview upload must be a PNG that matches the requester's pending request.

## How to get to it (user POV)

- Open **Settings → Channels** (消息通道; `ui/src/pages/settings/ui/settings/ChannelsSection.tsx`). With no connection it shows **微信（ClawBot）** and **连接微信**. With one it shows the **已连接** pill, window notice, read-only addressee, sync choices, **重新扫码**, and disconnect.
- A connection that follows the Primary Bot reads **当前对话对象：主 Bot · <名称>** (EN: **Talking to: Primary Bot · <name>**). An explicit target reads **当前对话对象：<名称>** with **恢复跟随主 Bot** (EN: **Follow the Primary Bot again**). There is no target selector; **当前对话对象：你的主 Bot** (`Talking to: your Primary Bot`) is a legacy fallback only, shown while the User has no Bot at all.
- While `channel_weixin` or `channel_telegram` is enabled, the Primary Bot's detail page keeps a **Channels** row (`data-bot-row="channels"`) under its behavior/notification group even before a connection exists. The subtitle reads **Connect WeChat or Telegram** (`连接微信或 Telegram`) when disconnected, **Connected to {channels}** (`已连接到 {channels}`) with the connected short names (`WeChat`, `Telegram`, or `WeChat · Telegram`) when healthy, and **Scan required** (`需重新扫码`) or **Temporarily interrupted** (`暂时中断`) for `reauth_required` or `paused`. A non-Primary Bot shows the row only when a channel targets it.
- The Primary Bot's empty Chat shows a quiet **Chat on WeChat or Telegram** (`在微信或 Telegram 中对话`) link below the suggestion chips. It appears after the Conversation loads, with no Messages, outside a Group, and while at least one channel flag is enabled; it opens **Settings → Channels**.
- In a Local Space's **Settings → Account & security → Connect phone** (or **Settings → Devices & security → Connect phone** in a personal Local Space), the same **Chat on WeChat or Telegram** (`在微信或 Telegram 中对话`) link appears in the relay and direct QR views and in the loopback fallback while at least one channel flag is enabled. It closes the phone flow and opens **Settings → Channels**. The Hosted Console's Account page does not show it.
- CLI entry points (`crates/neha-app/src/cli/channel.rs`):
  - `neha channel connect wechat [--bot <bot>]` — no `--bot` on a first connect follows the Primary Bot; a rescan keeps an existing explicit target; `--bot` sets one.
  - `neha channel target wechat <bot>` or `neha channel target wechat --follow` — set or clear the explicit target (mutually exclusive; usage error when both or neither are given).
  - `neha channel list`, `neha channel status [wechat]`, `neha channel set wechat --sync smart|wechat-only`, `neha channel disconnect wechat [--yes]`. `status wechat` prints a following target as `主 Bot（<名称>）`, or `主 Bot（当前无可用 Bot）` while no Bot is usable, and an explicit target as that Bot's name.
- HTTP surface (`crates/neha-space/src/commands/channel_api.rs`, `crates/neha-space/src/server/startup.rs`): `GET /api/channels`; `POST /api/channels/weixin/auth/start`; `GET /api/channels/weixin/auth/{auth}`; `PATCH /api/channels/weixin` with `target_bot_id`, `sync_mode`, or `follow_primary: true`; `DELETE /api/channels/weixin`. `ChannelSummary` reports the effective target plus `target_follows_primary`.
- In WeChat, answer a card with `1 #A2`, `0 #A2`, `2 #A2`, `<answer> #Q<tag>`, or `/skip #Q<tag>`. A bare reply settles the one item in the target Bot's Chat; when that Chat has nothing waiting, it settles the one item waiting in a Board or Group (another Bot's private Chat is never bare-answerable, and Credential/Control requests only in the target Chat). `全部允许` applies only to pending Approvals in the target Bot's Chat. A burst lists the first eight cards and points at `/status`.
- A Board Task result arrives as one buffered report per connection, flushing after 60 quiet seconds or 90 seconds from the first result. Canceled Tasks send nothing.
- Page delivery (`crates/neha-space/src/page_preview.rs`): a Hosted Space or a Local Space with a public HTTPS origin sends `页面：<title>` plus `/api/pages/<page>/content?v=<version>`; a Local Space without one asks the running Desktop app to render a PNG preview and sends the image, or `已生成页面：<title>（<摘要>），请打开 Neha 客户端查看。` when the preview fails.
- A navigation-only `present_action` Card adds a Hosted action link (`<origin>/?action=<target>`) or, on a pure Local Space, an honest Chinese path hint to the result text; clicking it only opens the matching page or dialog. When a finished Run contains an invitation Card, the Space resolves the invitation link for the acting admin and sends it once to that WeChat chat, without putting the link in the Model context or the Record.

## Driving it with control-neha

```bash
STATE=/tmp/neha-verify-state.json

node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"

# CLI surface against the real binary; no real WeChat account is involved.
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- channel --help
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- channel list
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- channel status wechat
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- channel target --help

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Recorded and mocked coverage entry points:

```bash
pnpm --dir ui exec vitest run src/pages/settings/ui/settings/ChannelsSection.test.tsx src/shared/account/PhoneConnectSection.test.tsx
cargo nextest run --locked --all-features -p neha-channel
cargo nextest run --locked --all-features -p neha-space channel
```

The discovery entries are covered by `src/pages/chat/ui/botPanel/BotSettings.test.tsx`, `src/pages/chat/ui/chat/MessageTimeline.menu.test.tsx`, `src/shared/account/PhoneConnectSection.test.tsx`, and the App-level cases in `src/app/App.panel.test.tsx` and `src/app/App.settings.test.tsx`.

## Gotchas

- A real connect needs a physical phone with WeChat 8.0.70 or later and the ClawBot plugin enabled under **我 → 设置 → 插件 → 微信ClawBot** to scan the code and confirm. Local automation cannot scan the QR code or receive real ClawBot messages; the local boundary is the disconnected/connected Settings states mocked in `ChannelsSection.test.tsx`, the CLI surface above, and the protocol/delivery tests in `crates/neha-channel/src/weixin/tests.rs`, `crates/neha-space/src/commands/channel_{inbound,outbound}.rs`, and `crates/neha-space/src/channel/service.rs`.
- `channel_weixin` and `channel_telegram` (for example `NEHA_FEATURE_CHANNEL_WEIXIN=false` / `NEHA_FEATURE_CHANNEL_TELEGRAM=false`) gate each channel per Deployment. Settings keeps the **Channels** (消息通道) entry and states that a disabled channel is unavailable. The three discovery entries above appear only while at least one of these flags is enabled.
- Target follow semantics: `PATCH {"follow_primary": true}` clears an explicit target; `target_bot_id` and `follow_primary` are mutually exclusive; `follow_primary: false` alone sets no setting. Deleting an explicit target falls back to the Primary Bot. The Primary Bot itself cannot be deleted or changed (`bot_delete` refuses with `Primary Bot cannot be deleted`, and `user_primary_bot_set` with another Bot refuses with `Primary Bot cannot be changed`), so a following connection never loses its target; neither case disconnects the channel or its token.
- Smart sync sends Board/Group waiting cards and Board Task reports; WeChat-only sends only replies to WeChat messages and WeChat-started waiting cards. Board/Group cards and Board Task results never enter a closed-window queue.
- Board/Group cards go to each User who may answer them, regardless of the connection's target Bot. Control and Credential cards stay in the target Bot's Chat. A single Chat Question keeps the old card form without `#Q` only when it is that Chat's only waiting item; Board/Group cards, merged lists, cross-Bot cards, and multi-item Chat batches show `#Q<tag>`.
- Page preview needs the Desktop app for that Local Space to be running when no public HTTPS origin exists; otherwise Neha sends the fallback notice. Page links in a channel still open the Page's authenticated `/content` address; the revocable anonymous `/p/<token>` link is a separate owner-managed feature on a configured public-pages origin ([pages.md](pages.md)).
- Use the shared verify-neha baseline (`--browser` requires `pnpm --dir scripts/e2e install --frozen-lockfile`) and never report a mocked Settings state as a real WeChat round trip.
