# Chat channel

[product.md](product.md) states observable Chat channel behavior. This page states runtime placement, auxiliary storage, poller fencing, egress policy, and Record-isolation invariants.

## Authority

Owned by channel. A Chat channel depends on [Space](../space/design.md) for storage, secrets, and HTTP boundaries, on [Cluster](../space/cluster/design.md) for pod ownership, on [Bot](../bot/design.md) for Run and Approval state, and on [Notification](../messaging/notification/product.md#delivery) for fallback delivery.

## Laws

1. A Chat channel adds no Event kind, projection, command, or protocol version; `HOT_STATE_MANIFEST_VERSION` and `PROTOCOL_VERSION` remain unchanged.
2. The Record holds no channel protocol state, and replay rebuilds none of the four auxiliary tables.
3. The bot token exists only in `space_secrets`, sealed under the Space's master key with `space_scope` and secret name as associated data.
4. At most one eligible poller holds a connection lease at a time; fenced or draining Pods never claim or renew leases, and lease plus Pod identity guard every write.
5. Delivery failures and `reauth_required` or `disabled` states never fail a Run.
6. Every outbound channel request uses HTTPS on an allowed WeChat host with redirects disabled and honors the Deployment egress policy.

## Components

| Component | Owns |
| --- | --- |
| `neha-channel` | iLink Bot protocol, AES-128-ECB+PKCS7 media codec, CDN download, Markdown downgrade and pagination, Session Guard |
| `neha-space::channel` | Connection and QR state, inbound routing, outbound delivery matrix, `/api/channels/*`, offline cleanup, persisted Approval tags |
| Hosting channel manager (`neha-host`) | Process-level long polling, poller leases, cold-Space wakeups, offline token unsealing |
| `neha-app::cli::channel` | The six `neha channel` commands |

`neha-channel` depends on no Neha runtime, Space, or Record type. `ChannelKind` is a closed enum holding `Weixin`; adding a kind adds a variant and protocol module.

```mermaid
flowchart LR
    Phone["WeChat account"] -->|"HTTPS long poll"| Poller["Hosting channel manager"]
    Poller -->|"signed internal POST"| Space["Space owner Pod"]
    Space -->|"outbound send"| Phone
    Space -->|"Messages, Files, and Cards"| Record[("Record")]
    Space -->|"connections and Run origins"| Aux[("Auxiliary tables")]
    Space -->|"bot token"| Secrets[("space_secrets")]
```

- **Offline polling**: Local and Standalone processes poll all active connections; Cluster Pods poll only leased connections. The poller reads connection rows and unseals tokens offline without activating cold Spaces, waking a Space only when a message arrives.
- **At-most-once claim**: Before routing a message, the poller claims its id so only the first claim delivers. Replayed ids skip silently, and a crash between claim and delivery drops the message rather than acting twice.

## Storage

Chat channels store state in four auxiliary tables that are never projections and never certified by the projection manifest. [Space](../space/design.md#schema-version) owns column lists and migrations.

| Table | Holds | Key |
| --- | --- | --- |
| `channel_connections` | Target Bot, external identities, cursor, context token, window, status, poller lease | `(space_id, id)`, unique `(space_id, user_id, channel_kind)` |
| `channel_inbound_messages` | Routed external message id and delivery state | `(space_id, connection_id, message_id)` |
| `channel_approval_tags` | One Approval's final short tag | `(space_id, connection_id, approval_id)`, unique `(space_id, connection_id, tag)` |
| `channel_run_origins` | Connection that started a Run | `(space_id, run_id)` |

- **Indexing and secrets**: PostgreSQL prefixes all four tables with `space_id` and indexes `idx_channel_connections_poll(space_id, status, poller_lease_until)`. The bot token lives in `space_secrets` named from the connection id, bound per [Space secrets](../space/design.md#secrets).
- **Cleanup and persistence**: Connection deletion removes the row, origins, receipts, Approval tags, and sealed token atomically (preferring an orphan token over a tokenless row). Run origins survive restarts without text or tokens; `allow_all` command ids key by Approval id.

## HTTP surface

Browser Session cookies or CLI bearer tokens authenticate every `/api/channels/*` route, with Host and Origin checks matching `/api/push`. No response carries `bot_token` or `last_context_token`.

| Route | Request | Response |
| --- | --- | --- |
| `GET /api/channels` | None | `ChannelsResponse { enabled, channels }` |
| `POST /api/channels/weixin/auth/start` | `{ target_bot_id? }` | `ChannelAuthStarted { auth_id, qrcode_content, expires_in }` |
| `GET /api/channels/weixin/auth/{auth}` | None | `ChannelAuthPoll { status, connection? }` |
| `PATCH /api/channels/{kind}` | `{ target_bot_id?, sync_mode? }` | `ChannelSummary` |
| `DELETE /api/channels/{kind}` | None | `204` |

- **Summaries**: `ChannelSummary` carries `kind`, `connected`, `status`, `sync_mode`, `target_bot_id`, `target_bot_name`, `proactive_window_active`, `last_inbound_at`, and `last_error`.
- **QR lifecycle**: `auth/{auth}` answers `wait`, `scanned`, `confirmed`, or `expired`; QR state lives in process memory for five minutes (`expires_in` seconds), and missing ids answer `expired`. `confirmed` seals the token, upserts the connection atomically, and increments `token_generation`.
- **Updates and availability**: Empty `PATCH` payloads are refused, and two-field updates apply atomically. When the Operator disables WeChat, `enabled` is false and routes report the channel unavailable.

## Inbound transport

- **Cluster-only route**: Only Cluster deployments serve `POST /internal/spaces/{id}/channel-inbound`; Local and Standalone answer `404` for the internal tree.
- **Authentication**: Reuses `NEHA_GATEWAY_SECRET` HMAC and `NEHA_TRUSTED_PROXIES` from [Space](../space/design.md#the-listener), refusing requests lacking either before channel code runs.
- **Idempotency and routing**: Each forward carries connection id and `command_id`, so replays record one Message and return the first result. Cold Spaces wake before forwarding, and `421` from a non-owner Pod triggers one owner refresh and one retry.

## Poller leases

- **Lease timing**: Leases last 20 seconds and renew every 6 seconds. PostgreSQL `EXTRACT(EPOCH FROM now())` decides expiry, never a Pod's local clock.
- **Election and fencing**: Cluster elects one Pod per connection by HRW over active Pods with non-empty `pod_addr`, writing `poller_pod_id` and `poller_lease_until`. `poll_allowed` guards every `claim_generation` path so fenced or draining Pods never claim or renew leases and release leases immediately on mid-page or mid-route drain.
- **Failover and modes**: Lapsed leases transfer to the next elected Pod resuming from `sync_cursor`. Local SQLite polls without leases, while PostgreSQL Standalone uses the same lease mechanism as Cluster.

## Session Guard

- **Generation guard**: Serializes per-connection requests and tracks `token_generation`; a request loaded with a stale generation MUST NOT overwrite a newer token.
- **Error transitions**: `-14` or HTTP 401 sets `reauth_required` and stops polling, and outbound sends (`send_text`, `deliver_file`) refuse `ReauthRequired` and `Disabled` connections. HTTP 429 skips the proactive message and pauses until `paused_until`.
- **Backoff and isolation**: Network errors back off at 2, 5, 15, 30, and 60 seconds and clear on success. Delivery failures never alter Run state or leave partial Messages.

## Media, egress, and SSRF

- **Media fetch and codec**: The Space fetches inbound attachments directly (pollers hold no File store), decrypting AES-128-ECB+PKCS7 bytes up to 32 MiB after decryption without recording the media key.
- **Host allowlist**: Every channel URL MUST use HTTPS on `*.weixin.qq.com` or `*.qq.com` with redirects disabled; credentials, fragments, or other hosts are refused before sending.
- **Egress precedence**: Outbound requests follow `NEHA_CHANNEL_WEIXIN_PROXY`, then `NEHA_OUTBOUND_PROXY`, then `allow_private_endpoints` and `NEHA_OUTBOUND_ALLOWLIST`. Invalid or non-UTF-8 proxy URLs fail closed; with `allow_private_endpoints = false` and no proxy, non-public DNS answers are refused.
- **Loopback boundaries**: Test builds MAY permit HTTP loopback targets, while production builds never reach one. Phone deep-link origins reject `.localhost` and IPv4 or IPv6 loopback addresses.

## Lifecycle and configuration

Lifecycle cleanup removes connection rows, sealed tokens, and origin rows idempotently; deleting the target Bot revokes the connection ([product](product.md#connection-states)). Unaware readers see an unchanged Record and projections because channel replies are ordinary Bot Messages.

| Variable | Meaning | Default |
| --- | --- | --- |
| `NEHA_CHANNEL_WEIXIN_ENABLED` | Enables WeChat on the Deployment | `true`; `0`, `false`, `off`, or `no` disables it |
| `NEHA_CHANNEL_WEIXIN_PROXY` | Egress proxy for channel requests | Falls back to `NEHA_OUTBOUND_PROXY` or direct egress; proxy resolves destination |

When a Hosted Operator turns WeChat off, the API reports it unavailable and Settings keeps the entry stating unavailability without a connect action.
