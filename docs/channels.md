# Chat channels

Neha can carry your Chat with a Bot, and the waiting requests you may answer in Boards and Groups, to **WeChat** (through Tencent's ClawBot, the iLink Bot API) and **Telegram** (through your own BotFather bot). A User may connect WeChat, Telegram, or both side by side with independent Target Bot and sync-mode settings. A Chat channel is a delivery layer beside the browser client, the CLI, and Web Push, and it holds no conversation of its own.

Both channels long-poll outbound over HTTPS, so they need no Webhook, no public address, and no open inbound port. A Local Space behind a home NAT connects the same way as a Standalone or Cluster Space. Both channels strictly enforce 1:1 private messaging with your bound account—Telegram bots never participate in external group, supergroup, or channel chats, and Vault secrets are never collected or transmitted through IM.

All channel system replies, waiting cards, buttons, and summaries follow your Neha UI language (`en-US` / `zh-CN`), synced automatically when you load Neha or switch languages in **Settings → Preferences**.

## What you can do in WeChat

| In WeChat | In Neha |
| --- | --- |
| A typed message | A User Message in the Chat with the current target Bot |
| A voice recording | The transcript when WeChat supplies one; otherwise the audio as a File |
| A photo, document, or video | A File in the Chat |
| The Bot's result or failure | The Chat's Message |
| A waiting Approval or Question card with its tag | An Approval or Question in the target Bot's Chat, a Board Task, or a Group |
| A Control request or Credential request card | A Control request or Credential request in the target Bot's Chat |
| A Page Card in a Run reply | A Page link, a preview image, or a short notice |
| A typing indicator | The current target Bot works on the request |

An inbound attachment larger than 32 MiB on WeChat (or 20 MiB download / 50 MiB upload on Telegram) is refused and records no File. Multi-file messages (including Telegram photo albums via `media_group_id`) are combined into a single Message carrying up to 10 Files, and a Bot's reply delivers all generated Files, App Cards, and View Cards cleanly. A WeChat reply carries at most 3500 Unicode characters (4000 on Telegram); a longer reply is split into parts that end with `[i/N]`.

A card from a Board starts with `[看板名 · 任务标题]` (Board name · task title); one from a Group starts with `[群名 · 主题]` (Group name · topic). Only an Approval or Question the User may answer comes from a Board or Group. Ordinary Board and Group results stay in Neha, and a Control or Credential request comes only from the target Bot's Chat.

## Before you connect

| Requirement | Detail |
| --- | --- |
| WeChat | 8.0.70 or later, with WeChat ClawBot turned on under **我 → 设置 → 插件** |
| Space | A Local, Standalone, or Cluster Space |
| Account | A signed-in User with a Bot the User can use |
| Network | Outbound HTTPS only; no public address, open port, or Webhook |

A User connects only their own WeChat account. The connection belongs to that User and talks to the User's Primary Bot. Every Member has one built-in Primary Bot that cannot be deleted or switched to another Bot, so the default target is stable. The User may name another Bot as the target from the CLI; until then, and after the User restores following, the connection follows the Primary Bot.

## Connect your WeChat account

### In the browser

1. On the phone, open WeChat 8.0.70 or later, go to **我 → 设置 → 插件 → 微信ClawBot**, and enable it.
2. Open **Settings → 消息通道** (the Channels section).
3. Choose **连接微信** (Connect WeChat), then scan the QR code with the account you want to bind.
4. Confirm the sign-in on the phone.

The dialog repeats the ClawBot path before the code. When the phone is the only device, choose **保存二维码图片** (Save QR code image) to download the code as a PNG and open it from WeChat's **扫一扫 → 相册**.

The section shows the connection when the phone confirms it. The QR code is valid for five minutes; when it expires, choose **刷新二维码** (Refresh QR code), and the dialog keeps its place while the new code replaces the old one.

A Space holds one WeChat connection per User. A new scan replaces the connection's token and keeps its target choice and sync mode. On a first connection, the channel follows the User's Primary Bot.

The section then shows green **已连接**. Until the first WeChat message, it asks you to send `你好` in WeChat ClawBot, which starts the Chat and opens the 24-hour push window.

You can also open **Settings → Channels** from the Primary Bot's detail page, its empty Chat, or **Settings → Account & security → Connect phone** (the entry is **Devices & security** in a personal Local Space). The detail page keeps a **Channels** (**消息通道**) row even before a connection exists; the empty Chat and phone flow show a **Chat on WeChat or Telegram** (**在微信或 Telegram 中对话**) link. These three entries appear only while `channel_weixin` or `channel_telegram` is enabled. The Hosted Console's Account page does not show the phone-flow link.

### From the CLI

```bash
neha channel connect wechat
neha channel connect wechat --bot <bot>
neha channel connect telegram
neha channel connect telegram --bot <bot>
```

For WeChat, the command repeats the WeChat 8.0.70 and ClawBot path requirement, prints the QR code and the address it encodes, then waits until the phone confirms, the code expires, or the lifetime the Space reports passes. For Telegram, the command reads your `@BotFather` token from `NEHA_TELEGRAM_BOT_TOKEN` or a hidden terminal prompt (never a shell flag), validates the bot via `getMe`, clears any conflicting webhook, registers `/status`, `/stop`, and `/help`, and prints a one-time `https://t.me/<bot>?start=<code>` pairing link (plus a terminal QR code). Open the link in a private 1:1 chat with your bot and tap **Start** to finish binding.

`--bot` names the target Bot; without it a first connection follows your Primary Bot, and a later bind keeps the target choice the connection already has. Only `--bot` on that bind changes the target. A Bot may be named by its name or its id.

## Connect your Telegram bot

### In the browser

1. Open `@BotFather` in Telegram, run `/newbot`, and copy the Bot Token.
2. Open **Settings → Channels** in Neha.
3. Paste the token in the **Telegram** section and choose **Verify token**.
4. Open the generated `https://t.me/<your_bot>?start=<code>` link (or scan its QR code) and tap **Start** in a 1:1 private chat with the bot.

Neha ignores any `/start` or message sent in a group, supergroup, or channel chat, and ignores messages from any Telegram user other than the paired account.

### What you can do in Telegram

| In Telegram | In Neha |
| --- | --- |
| A typed message or reply quote | A User Message in the target Bot's Chat (with quoted context preserved) |
| A photo album (`media_group_id`) | Batched (~500 ms, up to 10 items) into a single User Message carrying all Files |
| A voice note (`audio/ogg`) or audio file | Saved as a File attachment for the Bot, with a short localized duration echo |
| A document or video (up to 20 MiB inbound / 50 MiB outbound) | A File in the Chat |
| A waiting Approval, Question, Control, or Credential card | Native **Inline Keyboard** buttons (`Allow once`, `Always allow`, `Deny`, option buttons, `Skip`, or `Decline` + secure client link for Vault/Takeover) |
| Tapping an Inline Keyboard button | Immediately dismisses the button spinner (`answerCallbackQuery`), executes the decision idempotently, and updates the card in place (`editMessageText`) removing old buttons |
| Settling a card in Web/Desktop/CLI | Automatically clears the stale Telegram Inline Keyboard in place via `editMessageText` |
| Proactive results & Automations | Delivered immediately without a 24-hour window restriction, with `typing` indicators while the Bot runs |

## Answer a waiting request

An Approval card names the Bot, carries a tag such as `#A1`, and shows the tool, a short summary, the working directory when there is one, and the cautions the action carries. A caution says that an action cannot be undone, changes security, or shares data outside the Chat. An Approval tag stays bound to its Approval across a Space restart; an unknown or expired tag is refused rather than answering a newer card.

A Question from a Board or Group carries a tag of eight hexadecimal digits, such as `#Q3fa9c1e2`; a Question in a merged list carries one too. A Question tag is derived from the Question itself and stays the same. A Question in your Chat with the target Bot keeps its short form without a tag only when it is the only item waiting in that Chat. A Board or Group card always shows its tag. A reply with a tag settles the original item where it lives, in its Chat, Board, or Group.

Waiting cards pass through a four-second window. One card then arrives on its own; two or more become one list that keeps each card's source, summary, cautions, and tag when it has one. A very large burst lists the first eight cards and points to `/status` for the rest.

| Waiting item | Reply in WeChat |
| --- | --- |
| Approval | `1 #A<n>` allows once; `2 #A<n>` always allows where it can become a lasting rule; `0 #A<n>` denies |
| Question with a tag | `<answer or option number> #Q<tag>` answers; `/skip #Q<tag>` skips |
| Approval, when it is the only item that waits | `1`, `2`, or `0` alone; `同意`, `可以`, or `好` allows once; `不用` or `取消` denies; `允许`, `总是允许`, `拒绝`, `allow`, `always`, and `deny` also work |
| Question, when it is the only item that waits | An option number or answer text; `/skip` or `跳过` skips |
| Several waiting items | Include the card's tag; `全部允许` allows every pending Approval in the target Bot's Chat once |
| Control request | `0`, `0 #T<tag>`, `暂不`, or `skip` declines |
| Credential request | `0`, `0 #V<tag>`, `拒绝`, or `decline` declines; enter the value in a Neha client |

Delivered waiting cards are persisted in the Space database, so bare replies to a lone delivered card continue to work even after a Space restart or Cluster passivation. On Telegram, you can tap the card's native Inline Keyboard buttons directly instead of typing tags.

A Board or Group card asks for its tag. A bare reply still settles its item only under two rules. When exactly one item waits in your Chat with the target Bot, a bare number, synonym, or answer text settles it, even when a Board or Group also waits. When that Chat has nothing waiting, a bare reply settles the single item waiting for you in a Board or Group; another Bot's private Chat never takes a bare reply, and with two or more waiting items include the tag. A Credential or Control request is bare-answerable only in the target Bot's Chat.

`yes` and `no` are not accepted. Only `2`, `总是允许`, or `always` creates a lasting rule its scope names. `全部允许` applies only to pending Approvals in the target Bot's Chat and never settles a Board or Group card.

On a tagged Approval, `允许` or `allow` works in place of `1`, `总是允许` or `always` works in place of `2`, and `拒绝` or `deny` works in place of `0`.

`/status` reports the target Bot, the Chat state, and the waiting items in the target Bot's Chat, Boards, and Groups, and repeats their tags. An answer in WeChat is the same decision as an answer in the Chat; [Approvals](approvals.md) covers what each answer allows.

A Credential request sends only a reminder to WeChat. Enter the value in a Neha client; a value typed in WeChat never reaches the Vault.

## Commands

| Command | What it does |
| --- | --- |
| `/status` | Reports the target Bot, the Chat state, and the waiting items in the target Bot's Chat, Boards, and Groups, and repeats their tags |
| `/stop` | Stops the Run working for the Chat |
| `/help` | Lists the commands and the reply forms |

## Results and proactive messages

The connection has two sync modes:

| Work | 智能同步 (default) | 仅微信对话 |
| --- | --- | --- |
| A WeChat Run completes or fails | Sent | Sent |
| A WeChat Run waits on a card | Sent | Sent |
| A waiting Approval or Question you may answer in a Board or Group | Sent when the 24-hour window is open and no mute or fresh desktop Active lease covers it | Not sent |
| A Board Task completes or fails | Sent as one buffered report after 60–90 seconds, under the same proactive conditions | Not sent |
| A waiting Approval, Question, Credential, or Control request in the target Bot's Chat | Sent when the 24-hour window is open and no fresh desktop Active lease or mute covers it | Not sent |
| An Automation result in a Chat, however short | Sent when the 24-hour window is open and no fresh desktop Active lease or mute covers it | Not sent |
| A non-WeChat Run longer than 120 seconds | Sent when the 24-hour window is open, no fresh desktop Active lease exists, and no mute covers it | Not sent |
| A non-WeChat Run of 120 seconds or less | Not sent | Not sent |
| Progress, a tool call, or reasoning | Never sent | Never sent |

The 120-second boundary is exact: a non-WeChat Run of 120 seconds or less is not sent, and a longer one follows the long-task rule. An Automation result in a Chat is pushed however short it ran, because you were not at the desk when it started.

A WeChat-started result or waiting card arrives even when a lease or mute would suppress another notification. The Chat records every Message whether or not WeChat receives a notice.

A Board or Group card goes only to a User who may answer it, even when the card's Bot is not the connection's target Bot. A Board or Group Run's ordinary result is not sent; it stays in Neha. A Control or Credential request reaches WeChat only from the target Bot's Chat.

### Board Task results

After the Task owner's background Board Task completes or fails, its result waits in a 60–90 second sliding buffer. The buffer closes after 60 quiet seconds, or at 90 seconds from the first result, whichever comes first. A canceled Task sends nothing.

One Task sends a deterministic short report that names the Board, the Task, and whether it completed or failed. Two or more Tasks are merged into one plain-language report; when the merge model is unavailable, times out, or returns unusable text, a deterministic grouped list takes its place. One connection receives one message for a flush, never one message per Task.

A Board Task result follows the proactive rules: 智能同步, an active connection, an open 24-hour window, and no mute covering the Bot, Board, or Space. While a desktop client is actively viewing that Board, that Board's entries are left out of the report. 仅微信对话 sends no Board Task result.

### Pages in Run replies

When a Chat Run reply that reaches WeChat carries a Page Card, Neha sends the Page after the reply. The same rules as the Run result decide whether the reply reaches WeChat. Only a Page Card in a Run reply is sent; a later version of the Page is not sent again.

With a public HTTPS address—a Hosted Space, or a Local Space with Remote Access and a public origin—Neha sends `页面：<标题>` and a direct link to `/api/pages/<page>/content?v=<version>`. The Page is not public; the link may ask you to sign in to Neha.

On a Local Space with no public address and the desktop app running, the desktop app renders a sandboxed preview image and WeChat receives that image. The preview cannot reach the network or Node, times out after five seconds, has a width of 1080 pixels, and is a PNG of at most 2 MiB. If the desktop app is offline or the render times out, Neha sends `已生成页面：<标题>（<要点摘要>），请打开 Neha 客户端查看。`

### The 24-hour window (WeChat)

A proactive WeChat message is one WeChat did not just ask for, and it needs a WeChat message in the last 24 hours. Outside that window, individual proactive messages are skipped rather than flooded, and a bounded, desensitized summary (up to 20 items) is recorded; the next time you send a WeChat message to reopen the 24-hour window, Neha sends one concise digest of what happened while you were away and clears it atomically. Web Push, Telegram, and the desktop app remain available without a 24-hour window.

When the window is closed, Settings keeps the green **已连接** pill and adds a quiet line: `主动推送已暂时休眠：在微信发任意消息，即可恢复未来 24 小时的推送。` Any WeChat message opens a new 24-hour window. A connection that needs a new scan or is paused hides that line, because its real recovery is elsewhere.

When about two hours of the window remain—between 1.5 and 2.5 hours—and your own Run is still queued, working, or waiting after more than 120 seconds, or an unpaused Schedule or Watcher Automation you created is active/due within the next 24 hours, an active smart-sync connection sends one reminder: `微信主动推送窗口约 2 小时后到期；回复任意消息即可再延长 24 小时。` 仅微信对话 sends no reminder, and a mute covering the Bot or Space suppresses it. The reminder is sent once in each 24-hour window and any incoming WeChat message renews the window and resets it; a failed attempt is tried again on a later check. The once-per-window mark lives in memory, so a Space restart can send the same window's reminder once more.

A browser client on a desktop can report an Active lease for the Chat, Group, or Board it is being used for. A fresh lease suppresses notifications for another client. [Notifications](notifications.md#desktop-activity) covers the lease and the mutes.

## Manage the connection

| Action | In Settings | From the CLI |
| --- | --- | --- |
| Read the connection | Each channel section shows its state, target Bot selector, sync mode, and (for WeChat) 24-hour window | `neha channel list`, `neha channel status wechat`, `neha channel status telegram` |
| Read every connection | The section shows both WeChat and Telegram connections side by side | `neha channel status` prints every connected channel |
| Change the target Bot | Choose **Follow Primary Bot** or any usable Bot from the **Target Bot** dropdown | `neha channel target <wechat\|telegram> <bot>`, or `--follow` to follow the Primary Bot again |
| Change the sync mode | Choose **Smart sync** or **WeChat only / Channel only** | `neha channel set <wechat\|telegram> --sync smart\|channel-only\|wechat-only` |
| Disconnect | Choose the disconnect action twice | `neha channel disconnect <wechat\|telegram>`, then confirm; `--yes` skips the prompt |

When the connection follows your Primary Bot, the Target Bot dropdown selects **Follow Primary Bot · <name>**. Choosing another Bot updates the target immediately without re-scanning or re-pairing.

The CLI shows a following target as `主 Bot（<名称>）`, or `主 Bot（当前无可用 Bot）` while you have no usable Bot, and an explicit target as that Bot's name.

Each sync mode states what it sends under the control: smart sync answers what you ask in WeChat and pushes scheduled work, long Runs, and waiting requests after you leave the desk, while WeChat only answers what you ask in WeChat. A paused connection shows **暂时中断**, which is a delivery interruption rather than a closed 24-hour window.

Naming the current Primary Bot as the target stores following, not an override. A connection created by an earlier version may have the Primary Bot of that time stored as its target; on the next Space start a target that still names the current Primary Bot is cleared to following. A target that names another Bot stays an explicit choice; choose **恢复跟随主 Bot** or run `neha channel target wechat --follow` to follow your Primary Bot again.

Choosing or clearing an explicit target needs no new scan. Your Primary Bot cannot be deleted or changed, so the connection keeps following it. Deleting a Bot never disconnects WeChat: if the deleted Bot was your explicit target, the target clears and the connection follows your Primary Bot. If you can no longer use an explicit target, the connection falls back to your Primary Bot. A disconnect removes the connection and its credentials.

## Security and privacy

Messages, files, and media travel through Tencent's WeChat servers (for WeChat) or Telegram's Bot API servers (for Telegram). Neha stores an ordinary Message in the Chat, but the copy inside the external IM platform is outside Neha's control.

The bot token stays sealed in the Space's secrets. It never appears in the Record, a Message, or an API response.

The Space answers only a private 1:1 message whose sender is the bound WeChat or Telegram account. Messages from any other user, or from external group, supergroup, or channel chats, are dropped without starting a Run.

A Board or Group card reaches a channel connection only when that connection's User may answer it. A card from a Board or Group you cannot answer never reaches your IM client.

No [Vault](vault.md) value passes through WeChat or Telegram. A Credential request sends only a reminder, and the User enters the value in a Neha client. Never type a credential into WeChat or Telegram.

The bound IM account is your security trust zone: anyone who can use it can answer an Approval or Question for your Chat, Board, or Group. Keep the phone and the account secure, and disconnect when you no longer use them.

A disconnect removes the connection, its sealed token, its persisted delivered cards and missed notices, and the record of which Runs came from that connection. The deployment's channel manager stops polling it on its next reconcile, within about five seconds.

## Troubleshooting

| What you see | What to do |
| --- | --- |
| The QR code expired | Choose **刷新二维码** to replace it in place, or **连接微信** again. A code lasts five minutes. |
| A single phone cannot scan its own screen | Choose **保存二维码图片**, then open WeChat's **扫一扫 → 相册**. |
| The connection says 需重新扫码, or WeChat rejects the token with `-14` | Choose **重新扫码**. The Space does not retry a token WeChat rejected. |
| The connection says 暂时中断 | Delivery paused temporarily; the Space retries and a new WeChat message resumes it. Scan again if it persists. |
| The section shows the 主动推送已暂时休眠 line, and results stop arriving | The 24-hour window is closed. Send any message in WeChat to open a new one; the connection stays **已连接**. |
| The section says the channel is unavailable | An Operator turned off `channel_weixin` or `channel_telegram` under `[features]` (or `NEHA_FEATURE_CHANNEL_WEIXIN=false` / `NEHA_FEATURE_CHANNEL_TELEGRAM=false`) for the Deployment. Settings keeps the 消息通道 entry and states that the channel is unavailable; ask the Operator to enable it. |
| A message in WeChat starts no Run | The connection has no usable Bot. Every Member has a built-in Primary Bot; only a Member of a Local Space without a Hosted sandbox has none before pairing a computer, so pair one and Neha is created. An explicit target that is deleted or unusable falls back to your Primary Bot. |
| The target Bot is not the one I expected | The connection follows your Primary Bot, which cannot be changed. Set a target with `neha channel target wechat <bot>`, or restore following with `--follow`. |
| A Board or Group card did not reach WeChat | Only a waiting Approval or Question from a Board or Group is sent. The window, a mute, a fresh desktop view of that Board or Group, or 仅微信对话 also suppresses it. |
| A Board Task result did not reach WeChat | The window is closed, 智能同步 is off, a mute covers the Bot or Board, or a desktop client is viewing that Board. A canceled Task sends nothing. |
| A reply is read as a normal message instead of an answer | No single item can take it. Include the card's `#A<n>` or `#Q<tag>`; with one item in your Chat, a bare reply settles only that item. |
| A long result did not reach WeChat | A fresh desktop Active lease, a mute, or a closed window suppressed it. Open the Chat in Neha. |
| A Page link asks you to sign in | The Page is not public. Sign in to Neha to read it. |
| A Page preview did not arrive | The Local Space has no public HTTPS address, so the desktop app must be running to render the preview. Neha sends a short notice when it is offline or the render times out. |
| An attachment was refused | It is larger than 32 MiB. Send a smaller file. |
| A long reply arrives in parts | Each part ends with `[i/N]`; together they are the full reply. |

## Not offered

| Not offered | What happens instead |
| --- | --- |
| External group, supergroup, or channel chats | Each connection is strictly one User's private 1:1 IM conversation with their Bot; Neha Group and Board waiting cards come through that private conversation. |
| Several Bots in the same IM conversation | One target Bot per connection: the Primary Bot by default, or an explicit Bot chosen in Settings or with `neha channel target`. |
| Ordinary Board or Group results | Only a waiting Approval or Question from a Board or Group reaches the channel. |
| Page version updates | Only a Page Card in a Run reply is sent; a later version is not sent again. |
| Vault values in WeChat or Telegram | A reminder reaches the channel, and the value is entered in a Neha client. |
| A Webhook or a public address | The channel long-polls outbound over HTTPS. |
| Mid-run progress | The channel sends results and waiting cards only. |
