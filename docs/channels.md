# Chat channels

Neha can carry one of your Chats to WeChat through Tencent's ClawBot, the iLink Bot API. A Chat channel is a delivery layer beside the browser client, the CLI, and Web Push, and it holds no conversation of its own. WeChat is the only channel kind a Space offers.

The channel long-polls outbound over HTTPS, so it needs no Webhook and no public address. A Local Space behind a home NAT connects the same way as a Standalone or Cluster Space.

## What you can do in WeChat

| In WeChat | In Neha |
| --- | --- |
| A typed message | A User Message in the target Bot's Chat |
| A voice recording | The transcript when WeChat supplies one; otherwise the audio as a File |
| A photo, document, or video | A File in the Chat |
| The Bot's result or failure | The Chat's Message |
| A waiting request card with a short `#A<n>` number | An Approval, Question, Control request, or Credential request |
| A typing indicator | The target Bot works on the request |

An inbound attachment larger than 32 MiB is refused and records no File. A WeChat reply carries at most 3500 Unicode characters; a longer reply is split into parts that end with `[i/N]`.

## Before you connect

| Requirement | Detail |
| --- | --- |
| WeChat | 8.0.70 or later, with WeChat ClawBot turned on |
| Space | A Local, Standalone, or Cluster Space |
| Account | A signed-in User with a Bot the User can use |
| Network | Outbound HTTPS only; no public address, open port, or Webhook |

A User connects only their own WeChat account. The connection belongs to that User and posts to one target Bot.

## Connect your WeChat account

### In the browser

1. Open **Settings → Personal → 消息通道** (the Channels section).
2. Choose **连接微信** (Connect WeChat), then scan the QR code with the WeChat account you want to bind.
3. Confirm the sign-in on the phone.

The section shows the connection when the phone confirms it. The QR code is valid for five minutes; if it expires, start again with **连接微信**.

A Space holds one WeChat connection per User. A new scan replaces the connection's token and keeps its target Bot and sync mode.

### From the CLI

```bash
neha channel connect wechat
neha channel connect wechat --bot <bot>
```

The command prints the QR code and the address it encodes, then waits until the phone confirms, the code expires, or five minutes pass. `--bot` names the target Bot; without it the connection follows your Primary Bot. A later target change needs no new scan.

## Answer a waiting request

An Approval card carries a short number that belongs to the Chat, such as `#A1`. Reply with the answer and that number:

| Waiting item | Reply in WeChat |
| --- | --- |
| Approval | `1 #A<n>` allows once; `2 #A<n>` always allows; `0 #A<n>` denies |
| Approval, when it is the only item that waits | `1`, `2`, or `0` alone; `全部允许` always allows |
| Question | An option number or answer text; `/skip` answers skipped |
| Control request | `0`, `暂不`, or `skip` declines |
| Credential request | `0`, `拒绝`, or `decline` declines; enter the value in a Neha client |

Each tag stays bound to its own Approval, even when the Space restarts; an unknown or expired tag is refused instead of answering a newer card. `/status` repeats the waiting cards. An answer in WeChat is the same decision as an answer in the Chat; [Approvals](approvals.md) covers what each answer allows.

A Credential request sends only a reminder to WeChat. Enter the value in a Neha client; a value typed in WeChat never reaches the Vault.

## Commands

| Command | What it does |
| --- | --- |
| `/status` | Reports the connection and the work that waits, and gives the waiting cards fresh numbers |
| `/stop` | Stops the Run working for the Chat |
| `/help` | Lists the commands and the reply forms |

## Results and proactive messages

The connection has two sync modes:

| Work | 智能同步 (default) | 仅微信对话 |
| --- | --- | --- |
| A WeChat Run completes or fails | Sent | Sent |
| A WeChat Run waits on a card | Sent | Sent |
| A non-WeChat Run longer than 120 seconds | Sent when no fresh desktop Active lease names the Chat and no mute covers it | Not sent |
| A non-WeChat immediate reply | Sent only inside the 24-hour window | Not sent |
| Progress, a tool call, or reasoning | Never sent | Never sent |

A WeChat-started result or waiting card arrives even when a lease or mute would suppress another notification. The Chat records every Message whether or not WeChat receives a notice.

A proactive message is one WeChat did not just ask for, and it needs a WeChat message in the last 24 hours. Outside that window the message is skipped, not queued, and the result stays in the Chat. Web Push and the desktop app remain the fallback.

When the window is closed, Settings shows `主动推送窗口已休眠：在微信发任意消息即可恢复未来 24h 推送`. Any WeChat message opens a new 24-hour window.

A browser client on a desktop can report an Active lease for the Chat it is being used for. A fresh lease suppresses notifications for another client. [Notifications](notifications.md#desktop-activity) covers the lease and the mutes.

## Manage the connection

| Action | In Settings | From the CLI |
| --- | --- | --- |
| Read the connection | The section shows its state, target Bot, sync mode, and window | `neha channel list`, `neha channel status wechat` |
| Change the target Bot | Choose another Bot the User can use | `neha channel target wechat <bot>` |
| Change the sync mode | Choose **智能同步** or **仅微信对话** | `neha channel set wechat --sync smart` or `--sync wechat-only` |
| Disconnect | Choose the disconnect action twice | `neha channel disconnect wechat` |

A target change needs no new scan. A disconnect removes the connection and its credentials.

## Security and privacy

Messages, files, and media travel through Tencent's WeChat servers. Neha stores an ordinary Message in the Chat, but the copy inside WeChat is outside Neha's control.

The bot token stays sealed in the Space's secrets. It never appears in the Record, a Message, or an API response.

The Space answers only a message whose sender is the bound WeChat account. A message from any other WeChat user is dropped without starting a Run.

No [Vault](vault.md) value passes through WeChat. A Credential request sends only a reminder, and the User enters the value in a Neha client. Never type a credential into WeChat.

The WeChat account is your security trust zone: anyone who can use it can answer an Approval for your Chat. Keep the phone and the account secure, and disconnect when you no longer use them.

A disconnect removes the connection, its sealed token, and the record of which Runs came from WeChat. The connection stops polling and delivery at once.

## Troubleshooting

| What you see | What to do |
| --- | --- |
| The QR code expired | Choose **连接微信** again. A code lasts five minutes. |
| The connection says 需重新扫码, or WeChat rejects the token with `-14` | Scan again. The Space does not retry a token WeChat rejected. |
| The section says 主动推送休眠, and results stop arriving | Send any message in WeChat to open a new 24-hour window. |
| The section says the channel is unavailable | An Operator turned off `NEHA_CHANNEL_WEIXIN_ENABLED` for the Deployment. Ask the Operator to enable it. |
| A message in WeChat starts no Run | The connection has no usable target Bot. Choose a Bot the User can use in Settings. |
| A long result did not reach WeChat | A fresh desktop Active lease or a mute suppressed it. Open the Chat in Neha. |
| An attachment was refused | It is larger than 32 MiB. Send a smaller file. |
| A long reply arrives in parts | Each part ends with `[i/N]`; together they are the full reply. |

## Not offered

| Not offered | What happens instead |
| --- | --- |
| WeChat group chats | Each connection is one User's Chat with one Bot. |
| Several Bots in the same WeChat conversation | One target Bot per connection, changed in Settings or with `neha channel target`. |
| Vault values in WeChat | A reminder reaches WeChat, and the value is entered in a Neha client. |
| A Webhook or a public address | The channel long-polls outbound over HTTPS. |
| Mid-run progress | The channel sends results and waiting cards only. |
