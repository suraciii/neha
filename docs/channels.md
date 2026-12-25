# Chat channels

[English](channels.md) | [简体中文](zh-CN/channels.md)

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

An inbound attachment larger than 32 MiB on WeChat (or 20 MiB download / 50 MiB upload on Telegram) is refused and records no File. Multi-file messages (including Telegram photo albums via `media_group_id`) are combined into a single Message carrying up to 10 Files, and a Bot's reply delivers all generated Files, App Cards, and View Cards cleanly. A View Card's link actions arrive as `label: url` text and its embedded images as attachments, so the phone keeps the links and pictures without the Card's local tabs or controls. A WeChat reply carries at most 3500 Unicode characters (4000 on Telegram); a longer reply is split into parts that end with `[i/N]`.

A card from a Board starts with `[Board name · Task title]`; one from a Group starts with `[Group name · Topic]` (localized to your Neha UI language). Only an Approval or Question the User may answer comes from a Board or Group. Ordinary Board and Group results stay in Neha, and a Control or Credential request comes only from the target Bot's Chat.

## Before you connect

| Requirement | Detail |
| --- | --- |
| WeChat | 8.0.70 or later, with WeChat ClawBot turned on under **Me → Settings → Plugins** (`我 → 设置 → 插件`) |
| Space | A Local, Standalone, or Cluster Space |
| Account | A signed-in User with a Bot the User can use |
| Network | Outbound HTTPS only; no public address, open port, or Webhook |

A User connects only their own WeChat account. The connection belongs to that User and talks to the User's Primary Bot. Every Member has one built-in Primary Bot that cannot be deleted or switched to another Bot, so the default target is stable. The User may name another Bot as the target from Settings or the CLI; until then, and after the User restores following, the connection follows the Primary Bot.

## Connect your WeChat account

### In the browser

1. On the phone, open WeChat 8.0.70 or later, go to **Me → Settings → Plugins → WeChat ClawBot** (`我 → 设置 → 插件 → 微信ClawBot`), and enable it.
2. Open **Settings → Channels**.
3. Choose **Connect WeChat**, then scan the QR code with the account you want to bind.
4. Confirm the sign-in on the phone.

The dialog repeats the ClawBot path before the code. When the phone is the only device, choose **Save QR code image** to download the code as a PNG and open it from WeChat's **Scan → Album**.

The section shows the connection when the phone confirms it. The QR code is valid for five minutes; when it expires, choose **Refresh QR code**, and the dialog keeps its place while the new code replaces the old one.

A Space holds one WeChat connection per User. A new scan replaces the connection's token and keeps its target choice and sync mode. On a first connection, the channel follows the User's Primary Bot.

The section then shows green **Connected**. Until the first WeChat message, it asks you to send a message such as `hello` or `你好` in WeChat ClawBot, which starts the Chat and opens the 24-hour push window.

You can also open **Settings → Channels** from the Primary Bot's detail page, its empty Chat, or **Settings → Account & security → Connect phone** (**Devices & security** in a personal Local Space). The Primary Bot's settings keep a **Channels** row even before a connection exists; the empty Chat and the phone flow show a **Chat on WeChat or Telegram** link. These three entries appear only while `channel_weixin` or `channel_telegram` is enabled. The Hosted Console's Account page does not show the phone-flow link.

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
| A photo album | Batched briefly (up to 10 items) into a single User Message carrying all Files |
| A voice note or audio file | Saved as a File attachment for the Bot, with a short localized duration echo |
| A document or video (up to 20 MiB inbound / 50 MiB outbound) | A File in the Chat |
| A waiting Approval, Question, Control, or Credential card | Native inline buttons (`Allow once`, `Always allow`, `Deny`, single-choice option buttons, `Skip`, or `Decline` plus a secure client link for Vault or Control requests) |
| A multiple-choice Question or a short form | Plain text with numbered choices or fields; reply in your own words, with no inline option buttons |
| Tapping an inline button | Executes the decision once and updates the card in place, removing settled buttons |
| Settling a card in Web, Desktop, or CLI | Automatically clears the stale Telegram inline buttons in place |
| Proactive results and Automations | Delivered immediately without a 24-hour window restriction, with typing indicators while the Bot runs |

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

A Question can offer one choice, several choices, or a short form of 2 to 4 fields. Its multiple-choice list is marked `可多选` (`multi-select` in English) and numbers every choice; a short form lists each field with numbered choices, yes-or-no labels, or a text hint, and says you may answer just some fields in one plain-language reply. On Telegram, only a single-choice Question or an open text Question carries inline buttons, including `Skip`; a multiple-choice Question or a short form arrives as plain text with no inline option buttons. In WeChat and Telegram, answer a multiple-choice Question or a short form in your own words; a bare number is recorded as your text, not as an option index. `/skip` and `/skip #Q<tag>` still skip. The CLI shows the same Cards: `neha question list` marks a multiple-choice Question with `[multi-select]`, `neha question show` displays `multi-select` and each field, and `neha question answer <id> "…"` answers any Question with text while `--option` picks one option only on a single-choice Question.

Delivered waiting cards are persisted in the Space database, so bare replies to a lone delivered card continue to work even after a Space restart or Cluster passivation. On Telegram, you can tap the card's native Inline Keyboard buttons directly instead of typing tags.

A Board or Group card asks for its tag. A bare reply still settles its item only under two rules. When exactly one item waits in your Chat with the target Bot, a bare number, synonym, or answer text settles it, even when a Board or Group also waits. When that Chat has nothing waiting, a bare reply settles the single item waiting for you in a Board or Group; another Bot's Chat never takes a bare reply, and with two or more waiting items include the tag. A Credential or Control request is bare-answerable only in the target Bot's Chat.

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

| Work | Smart sync (default) | Channel only / WeChat only |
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

Neha looks for an Active lease from every client you use, on a phone as well as on a desktop. A desktop that loses focus or hides for about two minutes still counts as you being there: it reports that you are at the client without naming a Conversation, so the phone stays quiet for both results and waiting cards. Once that grace passes, the lease expires on its own and proactive notices resume.

When a waiting card is not about the Conversation you are looking at, Neha gives you about 60 seconds in the client before it escalates to the channel. If you open that Conversation or handle the card in Neha, nothing is sent; if it is still pending after the minute and you have not opened it, the card reaches the phone through the same proactive rules. While you are actively looking at that Conversation, no card for it is sent at all.

A WeChat-started result or waiting card arrives even when a lease or mute would suppress another notification. The Chat records every Message whether or not WeChat receives a notice.

If you answer or steer a channel-started Run in a Neha client while you are looking at its Chat, the result stays in Neha and the phone does not repeat it. Filling in a Vault secret is the exception: credentials cannot be typed in WeChat or Telegram, so the trip to Neha is forced, and the result still reaches the channel.

When you bind a second channel while the first one follows Smart sync, the new connection starts channel-only, so one piece of work does not reach two external chats. You can switch either connection to Smart sync at any time; Settings then shows one quiet line noting that both channels will receive proactive notices while you are away. A channel-originated Message in a Neha Chat is marked with a small monochrome icon showing the platform it came from, never a brand color.

A Board or Group card goes only to a User who may answer it, even when the card's Bot is not the connection's target Bot. A Board or Group Run's ordinary result is not sent; it stays in Neha. A Control or Credential request reaches WeChat only from the target Bot's Chat.

### Board Task results

After the Task owner's background Board Task completes or fails, its result waits in a 60–90 second sliding buffer. The buffer closes after 60 quiet seconds, or at 90 seconds from the first result, whichever comes first. A canceled Task sends nothing.

One Task sends a deterministic short report that names the Board, the Task, and whether it completed or failed. Two or more Tasks are merged into one plain-language report; when the merge model is unavailable, times out, or returns unusable text, a deterministic grouped list takes its place. One connection receives one message for a flush, never one message per Task.

A Board Task result follows the proactive rules: Smart sync, an active connection, an open 24-hour window, and no mute covering the Bot, Board, or Space. While a desktop client is actively viewing that Board, that Board's entries are left out of the report. Channel-only mode sends no Board Task result.

### Pages in Run replies

When a Chat Run reply that reaches WeChat carries a Page Card, Neha sends the Page after the reply. The same rules as the Run result decide whether the reply reaches WeChat. Only a Page Card in a Run reply is sent; a later version of the Page is not sent again.

With a public HTTPS address—a Hosted Space, or a Local Space with Remote Access and a public origin—Neha sends the Page title and a direct link to the Page. The Page is not public; the link may ask you to sign in to Neha.

On a Local Space with no public address and the desktop app running, the desktop app renders a sandboxed preview image (1080 px wide, up to 2 MiB PNG) and WeChat receives that image. If the desktop app is offline or rendering times out, Neha sends a short text summary prompting you to open the Neha client.

### The 24-hour window (WeChat)

A proactive WeChat message is one WeChat did not just ask for, and it needs a WeChat message in the last 24 hours. Outside that window, individual proactive messages are skipped rather than flooded, and a bounded, desensitized summary (up to 20 items) is recorded; the next time you send a WeChat message to reopen the 24-hour window, Neha sends one concise digest of what happened while you were away and clears it atomically. Web Push, Telegram, and the desktop app remain available without a 24-hour window.

When the window is closed, Settings keeps the green **Connected** pill and adds a quiet note explaining that proactive push is paused until you send any message in WeChat. Any WeChat message opens a new 24-hour window. A connection that needs a new scan or is paused hides that line, because its real recovery is elsewhere.

When about two hours of the window remain—between 1.5 and 2.5 hours—and your own Run is still queued, working, or waiting after more than 120 seconds, or an unpaused Schedule or Watcher Automation you created is active or due within the next 24 hours, an active Smart sync connection sends one reminder that the 24-hour push window is about to expire and that replying with any message extends it. Channel-only mode sends no reminder, and a mute covering the Bot or Space suppresses it. The reminder is sent once per 24-hour window and resets whenever an incoming WeChat message renews the window.

A browser or app client on a desktop or a phone can report an Active lease for the Chat, Group, or Board it is being used for. A fresh lease suppresses notifications for another client. [Notifications](notifications.md#client-activity) covers the lease and the mutes.

## Manage the connection

| Action | In Settings | From the CLI |
| --- | --- | --- |
| Read the connection | Each channel section shows its state, target Bot selector, sync mode, and (for WeChat) 24-hour window | `neha channel list`, `neha channel status wechat`, `neha channel status telegram` |
| Read every connection | The section shows both WeChat and Telegram connections side by side | `neha channel status` prints every connected channel |
| Change the target Bot | Choose **Follow Primary Bot** or any usable Bot from the **Target Bot** dropdown | `neha channel target <wechat\|telegram> <bot>`, or `--follow` to follow the Primary Bot again |
| Change the sync mode | Choose **Smart sync** or **WeChat only / Channel only** | `neha channel set <wechat\|telegram> --sync smart\|channel-only\|wechat-only` |
| Disconnect | Choose the disconnect action twice | `neha channel disconnect <wechat\|telegram>`, then confirm; `--yes` skips the prompt |

When the connection follows your Primary Bot, the Target Bot dropdown selects **Follow Primary Bot · <name>**. Choosing another Bot updates the target immediately without re-scanning or re-pairing.

The CLI displays a following target as your Primary Bot and an explicit target by that Bot's name.

Each sync mode states what it sends under the control: Smart sync answers what you ask in the channel and pushes scheduled work, long Runs, and waiting requests after you leave the desk, while Channel-only mode answers only what you ask in that channel. A paused connection shows **Temporarily interrupted**, which indicates a transient delivery issue rather than a closed 24-hour window.

Naming the current Primary Bot as the target stores following rather than a fixed override. To restore following from an explicit target, choose **Follow Primary Bot** in Settings or run `neha channel target <wechat|telegram> --follow`.

Choosing or clearing an explicit target needs no new scan. Your Primary Bot cannot be deleted or changed, so the connection keeps following it. Deleting a Bot never disconnects WeChat or Telegram: if the deleted Bot was your explicit target, the target clears and the connection falls back to your Primary Bot. A disconnect removes the connection and its credentials.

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
| The QR code expired | Choose **Refresh QR code** to replace it in place, or **Connect WeChat** again. A code lasts five minutes. |
| A single phone cannot scan its own screen | Choose **Save QR code image**, then open WeChat's **Scan → Album**. |
| The connection asks to scan again, or WeChat rejects the token with `-14` | Choose **Scan again**. The Space does not retry a token WeChat rejected. |
| The connection says **Temporarily interrupted** | Delivery paused temporarily; the Space retries and a new WeChat message resumes it. Scan again if it persists. |
| Proactive push is shown as paused, and results stop arriving | The 24-hour window is closed. Send any message in WeChat to open a new one; the connection stays **Connected**. |
| The section says the channel is unavailable | An Operator turned off `channel_weixin` or `channel_telegram` under `[features]` (or `NEHA_FEATURE_CHANNEL_WEIXIN=false` / `NEHA_FEATURE_CHANNEL_TELEGRAM=false`) for the Deployment. Ask the Operator to enable it. |
| A message in WeChat starts no Run | The connection has no usable Bot. Every Member has a built-in Primary Bot; only a Member of a Local Space without a Hosted sandbox has none before pairing a computer, so pair one and Neha is created. An explicit target that is deleted or unusable falls back to your Primary Bot. |
| The target Bot is not the one I expected | The connection follows your Primary Bot, which cannot be changed. Set a target with `neha channel target wechat <bot>`, or restore following with `--follow`. |
| A Board or Group card did not reach WeChat | Only a waiting Approval or Question from a Board or Group is sent. The window, a mute, a fresh desktop view of that Board or Group, or Channel-only mode also suppresses it. |
| A Board Task result did not reach WeChat | The window is closed, Smart sync is off, a mute covers the Bot or Board, or a desktop client is viewing that Board. A canceled Task sends nothing. |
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
