# Chat channel

## Authority

Owned by channel. A Chat channel depends on [Space](../space/product.md) for the Record, on [Bot](../bot/product.md) for the Runs it reports, on [Chat](../messaging/chat/product.md) and [Message](../messaging/message/product.md) for what it carries, and on [Vault](../vault/product.md) for Credential requests.

## Laws

1. A Chat channel is a delivery layer beside the Client, the CLI, and Web Push, and it holds no conversation of its own.
2. One `(Space, User, ChannelKind)` holds at most one connection, and one connection posts to one target Bot.
3. Every inbound message MUST come from the connected external account.
4. A proactive message outside the 24-hour window is skipped, never queued.

## What a Chat channel is for

A User who leaves the desk keeps the Chat within reach: a result arrives on a phone, an Approval waits in WeChat, and a photo sent there joins the Chat. The WeChat account is the User's own security trust zone.

WeChat is the only channel kind a Space offers. It uses the iLink Bot API (ClawBot) over outbound HTTPS long polling, so the channel needs no Webhook and runs in a Local Space behind a home NAT.

A Chat channel is a delivery layer, not a Plugin or an MCP server: it adds no tool and no Model access.

## Channels and capabilities

| Capability | In WeChat | In Neha |
| --- | --- | --- |
| Text | A typed message | A User Message in the target Bot's Chat |
| Voice | A voice recording | The transcript when WeChat supplies one; otherwise the audio as a File |
| Image | A photo | A File in the Chat |
| File | A document | A File in the Chat |
| Video | A video clip | A File in the Chat |
| Result | The Run's reply or failure | The Chat's Message |
| Waiting work | A card with a short `#A<n>` number | An Approval, Question, Control, or Credential request |
| Typing | A typing indicator | The target Bot works on the request |
| Commands | `/stop`, `/status`, `/help` | Run control, a state summary, and the command list |

An inbound attachment larger than 32 MiB is refused and records no File. A voice message with a transcript becomes text; one without a transcript is stored as an audio File.

## Binding WeChat

A User connects one WeChat account in Settings or with [the CLI](../cli/product.md#chat-channels). WeChat 8.0.70 or later is required, with ClawBot enabled under Me → Settings → Plugins, and the QR code stays valid for five minutes.

The connection is one `(Space, User, wechat)` triple. A later scan replaces the connection's token and keeps its target Bot and sync mode.

A connection posts to one target Bot: the User's [Primary Bot](../bot/product.md#primary-bot) unless the User chooses another Bot the User MAY use. The User MAY change the target in Settings or with `neha channel target`, and the change never needs a new scan.

A Run learns the connection that sent its request, so a long task still answers to WeChat after a Space restart.

## Connection states

| State | What it means | What ends it |
| --- | --- | --- |
| `active` | The connection polls and delivers | A failure, a disconnect, or a lifecycle end |
| `paused` | A temporary failure holds delivery; the token stays valid | A successful poll, a new WeChat message, or a disconnect |
| `reauth_required` | WeChat rejected the token with `-14` or HTTP 401, so polling stops | The User scans the QR code again |
| `disabled` | The User disconnected or a lifecycle event revoked the connection | The User connects WeChat again |

A connection whose token WeChat rejects is not retried with that token. A rate limit skips the proactive message it hit, and the Run's result stays in the Chat.

The Space revokes the connection and its sealed token when the Account is disabled, the Member leaves or is removed, the Space is disabled or deleted, or the target Bot is deleted. A deleted target Bot is never replaced by another Bot.

The User MAY disconnect WeChat at any time. A disconnect removes the connection, its token, and its record of which Runs came from WeChat.

## Commands and replies

| Command | What it does |
| --- | --- |
| `/help` | Lists the commands and the reply forms |
| `/status` | Reports the connection and the work that waits, and repeats the waiting cards' tags |
| `/stop` | Stops the Run working for the Chat |

An Approval card names the Bot, carries a short `#A<n>` number that belongs to the Chat, and shows the tool, a summary, the working directory, and the action's cautions.

| Card part | What it shows |
| --- | --- |
| Title | The Bot's name and the card's tag, such as `[Ada] 审批请求 (#A2)` |
| Content | The tool, a summary of at most 500 characters, and the working directory when one exists |
| Cautions | An action that cannot be undone, changes security, or shares data outside the Chat |
| Option `2` | The lasting scope it would cover, only when the Approval supports a lasting rule |

A reply of `1 #A<n>`, `2 #A<n>`, or `0 #A<n>` answers that card with Allow once, Always allow, or Deny.

The tag is stored with its Approval in the Space. A restart keeps the tag bound to its own request, and an unknown or expired tag is refused.

A Question takes a numbered option, `/skip`, or free text. `/skip` answers `skipped` and writes no Message; free text becomes the answer Message.

The Space reads a WeChat message in a fixed order:

| Order | Message | What happens |
| --- | --- | --- |
| 1 | The connection has no usable target Bot | The message starts no Run |
| 2 | `/stop`, `/status`, or `/help` | The command runs |
| 3 | A reply that names `#A<n>`, or `全部允许` | That Approval, or every waiting Approval, is answered |
| 4 | A pending Question | Its option, `/skip`, or free text answers it |
| 5 | The exact words below, when one item waits | That item is answered |
| 6 | Any other text or media | A Run starts for the target Bot |

When exactly one item waits, these words answer it:

| Waiting item | Words |
| --- | --- |
| Approval | `1`, `允许`, or `allow` allows once; `2`, `总是允许`, or `always` always allows; `全部允许` allows every waiting Approval once; `0`, `拒绝`, or `deny` denies |
| Question | `/skip` skips; free text answers |
| Control request | `0`, `暂不`, or `skip` declines |
| Credential request | `0`, `拒绝`, or `decline` declines; the value is entered in a Neha client |

When one Approval waits, `1`, `2`, or `0` answers it directly. When several wait, a reply names the tag, such as `1 #A2`, or says `全部允许` to answer every waiting Approval of the Chat with Allow once.

`全部允许` creates no lasting rule. A reply of `2`, `总是允许`, or `always` creates the lasting rule its scope names.

## Media and formatting

A reply is Markdown in the Chat and plain text in WeChat. Headings, bold text, code blocks, tables, and links become readable plain text, and a code block keeps its body and indentation.

One WeChat message carries at most 3500 Unicode characters. A longer reply is split first at a blank line, then at a code-block boundary, then at a newline, and each piece ends with ` [i/N]`.

A link to a Hosted or external origin MAY appear as an HTTPS deep link. A loopback `.localhost` address MUST NOT reach WeChat.

## Delivery and the proactive window

The connection has two sync modes. `smart` is the default, and `wechat_only` delivers only work WeChat started.

| Work | `smart` | `wechat_only` |
| --- | --- | --- |
| A WeChat Run completes or fails | Sent | Sent |
| A WeChat Run waits on a card | Sent | Sent |
| An Automation or Standing Work result, at any duration | Sent when the window is open and no fresh [Active lease](../messaging/notification/product.md#desktop-activity) or Mute covers it | Not sent |
| A non-WeChat Run waits on a card | Sent when the window is open and no fresh [Active lease](../messaging/notification/product.md#desktop-activity) or Mute covers it | Not sent |
| A non-WeChat User Run runs 120 seconds or less | Not sent | Not sent |
| A non-WeChat User Run runs longer than 120 seconds | Sent when the window is open and no fresh [Active lease](../messaging/notification/product.md#desktop-activity) names the Chat and no Mute covers it | Not sent |
| Progress, a tool call, or reasoning | Never sent | Never sent |

The 120-second boundary is exact: a non-WeChat User Run of 120 seconds or less is not sent, and a longer one follows the long-task rule. An Automation or Standing Work result is pushed however short it ran, because the User was not at the desk.

A WeChat-started result or Waiting card is sent even when an Active lease or a Mute would suppress another notification. The matrix decides notifications; the Chat records every Message whether or not WeChat receives a notice.

A proactive message is one the WeChat account did not just ask for. It MUST have a `last_inbound_at` within 24 hours and a non-empty token. A message outside that window is skipped, not queued, and Web Push or the desktop app remains the fallback.

A healthy connection stays `已连接` while the window is closed, and Settings only adds a quiet line under it.

- The line reads `主动推送已暂时休眠` and asks the User to send any message in WeChat to reopen the window.
- Before the first message, Settings asks the User to send `你好`; a connection that needs a new scan or is paused shows no window line.

Any WeChat message opens a new 24-hour window.

## Privacy and trust boundaries

The WeChat account belongs to the User, so it is the User's security trust zone. An Approval answered there MAY allow one action, always allow, or deny, as [Bot](../bot/product.md#asking-before-an-action) states.

The Space answers a WeChat message only when its sender identity equals the connection's external user identity. Any other sender is dropped without a Run.

A Credential request sends only a reminder to WeChat. The User enters the value in a Neha client, and a value typed in WeChat never reaches the Vault.

The bot token stays sealed in the Space's secrets and never appears in the Record, a Message, or an API response.

A media address WeChat supplies is fetched only over HTTPS from a WeChat host. A different host is refused and records no File.

## Not offered

| Not offered | What the channel does instead |
| --- | --- |
| Group-chat mapping | Each connection is one User's Chat with one Bot |
| Several Bots in WeChat | One target Bot per connection, changed in Settings or the CLI |
| Vault values in WeChat | A reminder reaches WeChat, and the value is entered in a Neha client |
| A separate service | The channel runs inside the Space's process |
| A Webhook | The channel long-polls outbound over HTTPS |
| Mid-run progress | The channel sends results and waiting cards only |
