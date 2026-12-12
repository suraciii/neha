# Chat channel

## Authority

Owned by channel. A Chat channel depends on [Space](../space/product.md) for the Record, on [Bot](../bot/product.md) for Runs, on [Messaging](../messaging/product.md#chat) for Chats and Messages, and on [Vault](../vault/product.md) for Credential requests.

## Laws

1. A Chat channel is a delivery layer beside the Client, the CLI, and Web Push, and holds no conversation of its own.
2. One `(Space, User, ChannelKind)` holds at most one connection, and one connection posts to one target Bot.
3. Every inbound message MUST come from the connected external account.
4. A proactive message outside the 24-hour window is skipped, never queued.

## What a Chat channel is for

A Chat channel keeps one User's Chat within reach away from the desk: results arrive on a phone, Approvals wait in WeChat, and photos sent there join the Chat. The WeChat account is the User's own security trust zone.

WeChat is the sole channel kind a Space offers. It uses the iLink Bot API (ClawBot) over outbound HTTPS long polling, requiring no Webhook and working in a Local Space behind home NAT. It is a delivery layer, not a Plugin or MCP server, adding no tool or Model access.

## Channels and capabilities

| Capability | In WeChat | In Neha |
| --- | --- | --- |
| Text | Typed message | User Message in the target Bot's Chat |
| Voice | Voice recording | Transcript when WeChat supplies one; otherwise audio File |
| Image | Photo | File in the Chat |
| File | Document | File in the Chat |
| Video | Video clip | File in the Chat |
| Result | Run reply or failure | Chat Message |
| Waiting work | Card with a short `#A<n>` tag | Approval, Question, Control, or Credential request |
| Typing | Typing indicator | Target Bot working on the request |
| Commands | `/stop`, `/status`, `/help` | Run control, state summary, and command list |

An inbound file larger than 32 MiB is refused and records no File. A voice message with a transcript becomes text; one without a transcript is stored as an audio File.

## Binding WeChat

- **Pairing**: A User connects one WeChat account in Settings or with [the CLI](../cli/product.md). Pairing requires WeChat 8.0.70 or later with ClawBot enabled (`Me -> Settings -> Plugins`), and each QR code expires after five minutes.
- **Identity and rescan**: Each connection is one `(Space, User, wechat)` triple. Rescanning replaces the token while keeping the target Bot and sync mode.
- **Target Bot**: A connection defaults to the User's [Primary Bot](../bot/product.md#primary-bot) unless the User picks another usable Bot. Retargeting in Settings or via `neha channel target` needs no rescan.
- **Origin persistence**: A Run records the originating connection, so a long task still answers to WeChat after a Space restart.

## Connection states

| State | Meaning | Ended by |
| --- | --- | --- |
| `active` | Polls and delivers | Failure, disconnect, or lifecycle end |
| `paused` | Temporary failure holds delivery; token stays valid | Successful poll, new WeChat message, or disconnect |
| `reauth_required` | WeChat rejected the token with `-14` or HTTP 401; polling stops | User scans the QR code again |
| `disabled` | User disconnected or lifecycle event revoked the connection | User connects WeChat again |

- **Rejected tokens and rate limits**: A rejected token is never retried, and outbound sends refuse `reauth_required` and `disabled` connections. Rate limits skip the hit proactive message while keeping the Run result in Chat.
- **Revocation**: The Space revokes the connection and token on Account disable, Member leave or removal, Space disable or deletion, or target Bot deletion. A deleted target Bot is never replaced automatically.
- **Disconnect**: The User MAY disconnect WeChat at any time, removing the connection, its token, and its Run-origin records.

## Commands and replies

| Command | Effect |
| --- | --- |
| `/help` | Lists commands and reply forms |
| `/status` | Reports connection state, waiting work, and waiting card tags |
| `/stop` | Stops the Run working for the Chat |

| Approval card part | Shows |
| --- | --- |
| Title | Bot name and tag, such as `[Ada] 审批请求 (#A2)` |
| Content | Tool, summary up to 500 characters, and working directory when present |
| Cautions | Actions that cannot be undone, change security, or share data outside the Chat |
| Option `2` | Lasting scope covered, only when the Approval supports a lasting rule |

- **Approval tags**: Each `#A<n>` tag is stored with its Approval in the Space, surviving restarts. Replies `1 #A<n>`, `2 #A<n>`, and `0 #A<n>` answer Allow once, Always allow, or Deny; unknown or expired tags are refused.
- **Questions**: A Question accepts a numbered option, `/skip` (answering `skipped` with no Message), or free text (recording an answer Message).

| Order | Inbound message | Action |
| --- | --- | --- |
| 1 | Connection has no usable target Bot | Starts no Run |
| 2 | `/stop`, `/status`, or `/help` | Executes the command |
| 3 | Reply naming `#A<n>`, or `全部允许` | Answers that Approval, or every waiting Approval |
| 4 | Pending Question | Option, `/skip`, or free text answers it |
| 5 | Exact keywords below, when one item waits | Answers that item |
| 6 | Any other text or media | Starts a Run for the target Bot |

| Single waiting item | Accepted replies |
| --- | --- |
| Approval (single) | `1`, `允许`, `allow` (once); `2`, `总是允许`, `always` (lasting rule); `0`, `拒绝`, `deny` (deny) |
| Approvals (all) | `全部允许` allows every waiting Approval once with no lasting rule |
| Question | `/skip` skips; free text answers |
| Control request | `0`, `暂不`, or `skip` declines |
| Credential request | `0`, `拒绝`, or `decline` declines; values enter only in a Neha client |

When one Approval waits, `1`, `2`, or `0` answers it directly. When several wait, reply with a tag (such as `1 #A2`) or `全部允许`. Sending `2`, `总是允许`, or `always` creates the named lasting rule.

## Media and formatting

- **Plain text conversion**: Bot Markdown converts to readable plain text in WeChat (headings, bold, tables, links), preserving code-block bodies and indentation.
- **Pagination**: Each WeChat message carries at most 3500 Unicode characters. Longer replies split first at blank lines, then code-block boundaries, then newlines, ending each piece with ` [i/N]`.
- **Deep links**: Hosted or external origins MAY appear as HTTPS deep links. `.localhost` and IPv4 or IPv6 loopback addresses MUST NOT reach WeChat.

## Delivery and the proactive window

Two sync modes exist: `smart` (default) and `wechat_only` (delivers only work WeChat started).

| Work | `smart` | `wechat_only` |
| --- | --- | --- |
| WeChat Run completes or fails | Sent | Sent |
| WeChat Run waits on a card | Sent | Sent |
| Automation result (any duration) | Sent if window open and no fresh [Active lease](../messaging/notification/product.md#desktop-activity) or Mute applies | Not sent |
| Non-WeChat Run waits on a card | Sent if window open and no fresh [Active lease](../messaging/notification/product.md#desktop-activity) or Mute applies | Not sent |
| Non-WeChat User Run <= 120 seconds | Not sent | Not sent |
| Non-WeChat User Run > 120 seconds | Sent if window open, no fresh [Active lease](../messaging/notification/product.md#desktop-activity) on Chat, and no Mute | Not sent |
| Progress, tool calls, or reasoning | Never sent | Never sent |

- **Timing and overrides**: The 120-second boundary is exact, while Automation results push at any duration. WeChat-started results and waiting cards bypass Active leases and Mutes; the Chat records every Message regardless.
- **Proactive window**: Any message not directly replying to WeChat requires `last_inbound_at` within 24 hours and a non-empty token. Out-of-window messages are skipped (never queued), leaving Web Push or desktop notifications as fallback; any inbound WeChat message opens a new 24-hour window.
- **Window indicator**: A closed-window connection stays `已连接` with `主动推送已暂时休眠`, prompting any message. Before first contact Settings asks for `你好`; paused or `reauth_required` connections omit it.

## Privacy and trust boundaries

- **Trust zone**: The WeChat account is the User's security trust zone, so Approvals answered there MAY allow once, always allow, or deny per [Approvals](../bot/approvals/product.md).
- **Sender binding**: The Space processes a WeChat message only when its sender identity equals the connection's bound external user identity; all others drop without a Run.
- **Secrets and tokens**: Credential requests send a reminder only, and values typed in WeChat never reach the Vault. The bot token stays sealed in Space secrets and never enters the Record, a Message, or an API response.
- **Media host policy**: Inbound media URLs fetch only over HTTPS from a WeChat host; any other host is refused with no File recorded.

## Not offered

| Not offered | Channel behavior instead |
| --- | --- |
| Group-chat mapping | One connection maps to one User's Chat with one Bot |
| Several Bots in WeChat | One target Bot per connection, changed in Settings or CLI |
| Vault values in WeChat | Reminder sent to WeChat; value entered in a Neha client |
| Separate service | Runs inside the Space process |
| Webhook | Outbound HTTPS long polling |
| Mid-run progress | Results and waiting cards only |
