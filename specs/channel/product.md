# Chat channel

## Authority

Owned by channel. Depends on [Space](../space/product.md) for the Record, [Bot](../bot/product.md) for Runs, [Messaging](../messaging/product.md#chat) for Chats and Messages, and [Vault](../vault/product.md) for Credential requests.

## Laws

1. A Chat channel is a delivery layer beside the Client, the CLI, and Web Push, and holds no conversation of its own.
2. One `(Space, User, ChannelKind)` holds at most one connection, and one connection posts to one target Bot.
3. Every inbound message MUST come from the connected external account.
4. A proactive message outside the 24-hour window is skipped, never queued.

## Binding and scope

WeChat (iLink Bot / ClawBot) is the sole channel kind, running inside the Space over outbound HTTPS long polling with no Webhook, tool, or Model access.

- **Pairing and targeting**: Pairing requires WeChat 8.0.70+ with ClawBot enabled and a 5-minute QR code. Connections default to the User's [Primary Bot](../bot/product.md#primary-bot); rescanning replaces the token while keeping target Bot and sync mode, and retargeting needs no rescan.
- **Origin and media**: Runs record their originating connection so long tasks reply to WeChat across Space restarts. Inbound files over 32 MiB refuse unrecorded; voice messages with transcripts become text, else audio Files.

## Connection states

| State | Meaning | Ended by |
| --- | --- | --- |
| `active` | Polls and delivers | Failure, disconnect, or lifecycle end |
| `paused` | Temporary failure holds delivery; token stays valid | Successful poll, inbound message, or disconnect |
| `reauth_required` | WeChat rejected token (`-14` or HTTP 401); polling stops | User rescans QR code |
| `disabled` | User disconnected or lifecycle event revoked connection | User connects again |

- **Rejection and revocation**: Rejected tokens never retry, outbound sends refuse `reauth_required` and `disabled`, and rate limits skip only the hit proactive message. Account disable, Member leave/removal, Space disable/deletion, target Bot deletion (never auto-replaced), or User disconnect revokes the connection, token, and Run-origin records.

## Commands, replies, and formatting

- **Inbound order**: Missing usable target Bot starts no Run. Otherwise route in order: commands (`/stop`, `/status`, `/help`), `#A<n>` or `全部允许`, pending Question, single-item keyword, then new Run.
- **Approval tags**: Persisted `#A<n>` tags survive restarts (`1 #A<n>` once, `2 #A<n>` lasting when supported, `0 #A<n>` deny). Unknown or expired tags refuse; `全部允许` allows every waiting Approval once.
- **Single-item replies**: When one item waits, Approvals accept `1`/`允许`/`allow` (once), `2`/`总是允许`/`always` (lasting), or `0`/`拒绝`/`deny`. Questions accept numbered options, `/skip`, or text; Control accepts `0`/`暂不`/`skip`; Credentials accept `0`/`拒绝`/`decline` only.
- **Formatting and links**: Bot Markdown downgrades to plain text preserving code blocks and splits at ≤ 3500 Unicode characters (blank lines, code blocks, newlines) suffixed ` [i/N]`. Hosted HTTPS deep links MAY appear, while `.localhost` and IPv4/IPv6 loopback addresses MUST NOT reach WeChat.

## Delivery and the proactive window

Sync mode is `smart` (default) or `wechat_only` (delivers only WeChat-started work); progress, tool calls, and reasoning are never sent.

| Work | `smart` | `wechat_only` |
| --- | --- | --- |
| WeChat Run result, failure, or waiting card | Sent (bypasses Active lease and Mute) | Sent (bypasses Active lease and Mute) |
| Automation result (any duration) or non-WeChat waiting card | Sent if window open and unblocked by [Active lease](../messaging/notification/product.md#desktop-activity) or Mute | Not sent |
| Non-WeChat User Run > 120 seconds (exact boundary) | Sent if window open and unblocked by [Active lease](../messaging/notification/product.md#desktop-activity) or Mute | Not sent |
| Non-WeChat User Run <= 120 seconds | Not sent | Not sent |

- **Proactive window**: Non-reply sends require `last_inbound_at` within 24 hours and a non-empty token; out-of-window sends skip without queueing (leaving Web Push or desktop fallback). Any inbound message opens a fresh 24-hour window; closed-window connections stay connected with a dormant prompt.

## Privacy and trust boundaries

- **Trust zone and sender binding**: The WeChat account is the User's trust zone ([Approvals](../bot/approvals/product.md)). The Space accepts inbound messages only when the sender matches the bound external user identity; all others drop without a Run.
- **Secrets and media hosts**: Credential requests send reminders only and WeChat text never enters Vault; sealed bot tokens never enter Record, Messages, or API responses. Inbound media fetches HTTPS from WeChat hosts only, refusing others unrecorded.
