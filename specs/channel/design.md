# Chat channel

[product.md](product.md) states what a Chat channel offers. This page states where its code runs, what it stores, and the invariants that keep it outside the Record.

## Authority

Owned by channel. A Chat channel depends on [Space](../space/design.md) for storage and its HTTP surface, on [Bot](../bot/design.md) for Run and Approval state, and on [Notification](../messaging/notification/product.md#delivery) for the delivery a skipped message leaves to other clients.

## Laws

1. A Chat channel is a delivery layer: it adds no Event kind, projection, command, or protocol version.
2. The Record holds no channel protocol state, and replay rebuilds none of the four auxiliary tables.
3. The bot token exists only in `space_secrets`, sealed under the Space's master key.
4. One poller holds one connection at a time; its lease and Pod id guard every write.
5. A delivery failure never fails a Run.
6. Every outbound request uses HTTPS on a WeChat host, with redirects disabled.

## Components

| Component | Owns |
| --- | --- |
| `neha-channel` | The iLink Bot protocol, the AES-128-ECB+PKCS7 media codec, CDN download, Markdown downgrade and pagination, and the Session Guard |
| `neha-space::channel` | Connection and QR state, inbound routing, the outbound delivery matrix, `/api/channels/*`, and offline cleanup. An Approval's final tag is stored in its Space, so a restart cannot name a newer Approval. |
| The Hosting channel manager (`neha-host`) | Process-level long polling, poller leases, cold-Space wakeups, and token unsealing without a Space runtime |
| `neha-app::cli::channel` | The six `neha channel` commands |

`neha-channel` depends on no Neha runtime, Space, or Record type. `ChannelKind` is a closed enum with one value, `Weixin`; a new kind adds a variant and its own protocol module.

```mermaid
flowchart LR
    Phone["WeChat account"] -->|"HTTPS long poll"| Poller["Hosting channel manager"]
    Poller -->|"signed internal POST"| Space["Space owner Pod"]
    Space -->|"outbound send"| Phone
    Space -->|"Messages, Files, and Cards"| Record[("Record")]
    Space -->|"connections and Run origins"| Aux[("Auxiliary tables")]
    Space -->|"bot token"| Secrets[("space_secrets")]
```

A Local or Standalone process polls every active connection. A Cluster process polls the connections its Pod owns, and the lease row proves ownership.

The poller reads connection rows and unseals the token through the offline backend. It MUST NOT activate a cold Space to poll; the Space starts only when a message arrives.

Before delivering one message, the poller claims its id; only the first claim routes. A replayed id is skipped instead of re-reading a changed waiting state. A crash between the claim and delivery drops that message rather than acting twice.

## Storage

Schema 42 adds `channel_connections`, `channel_inbound_messages`, `channel_approval_tags`, and `channel_run_origins`. None is a projection: replay never rebuilds them, and no projection manifest certifies them.

| Table | Holds | Key |
| --- | --- | --- |
| `channel_connections` | One connection: the target Bot, external identities, cursor, context token, window, status, and poller lease | `(space_id, id)`, unique `(space_id, user_id, channel_kind)` |
| `channel_inbound_messages` | One routed external message id and its delivery state | `(space_id, connection_id, message_id)` |
| `channel_approval_tags` | One Approval's final short tag | `(space_id, connection_id, approval_id)`, unique `(space_id, connection_id, tag)` |
| `channel_run_origins` | The connection that started a Run | `(space_id, run_id)` |

[Space](../space/design.md#schema-version) owns the column list and the migration rules. PostgreSQL prefixes all four tables with `space_id` and indexes `idx_channel_connections_poll(space_id, status, poller_lease_until)`.

The bot token is a `space_secrets` row named from the connection id. Its associated data binds `space_scope` and the secret name, as [Space](../space/design.md#secrets) states.

Deleting a connection deletes its row, origin rows, routed-message receipts, Approval tags, and sealed token in one transaction. An orphan token is safer than an active row without one.

A Run origin row survives a process restart, so a long task that WeChat started still answers to WeChat. The origin row holds no Message text and no token.

## HTTP surface

The browser Session cookie or a CLI bearer token authenticates every `/api/channels/*` route. Host and Origin checks match `/api/push`, and no response carries `bot_token` or `last_context_token`.

| Route | Request | Response |
| --- | --- | --- |
| `GET /api/channels` | None | `ChannelsResponse { enabled, channels }` |
| `POST /api/channels/weixin/auth/start` | `{ target_bot_id? }` | `ChannelAuthStarted { auth_id, qrcode_content, expires_in }`, with `expires_in` in seconds |
| `GET /api/channels/weixin/auth/{auth}` | None | `ChannelAuthPoll { status, connection? }` |
| `PATCH /api/channels/{kind}` | `{ target_bot_id?, sync_mode? }` | `ChannelSummary` |
| `DELETE /api/channels/{kind}` | None | `204` |

`ChannelsResponse` carries `enabled` and the signed-in User's `ChannelSummary` list. `ChannelSummary` carries `kind`, `connected`, `status`, `sync_mode`, `target_bot_id`, `target_bot_name`, `proactive_window_active`, `last_inbound_at`, and `last_error`.

`GET /api/channels/weixin/auth/{auth}` answers `wait`, `scanned`, `confirmed`, or `expired`. A `confirmed` answer writes the sealed token and upserts the connection in one transaction, then increments `token_generation`.

A QR login lives in process memory for five minutes, and `expires_in` reports that lifetime in seconds. A missing or expired `auth_id` answers `expired`.

A `PATCH` that names no field is refused, and one that names both fields applies them in one update. `enabled` is false when the Operator turns the channel off; the routes then report the channel as unavailable.

## Inbound transport

Only a Cluster deployment serves `POST /internal/spaces/{id}/channel-inbound`. A Local or Standalone deployment answers `404` for the whole internal tree.

The route reuses the `NEHA_GATEWAY_SECRET` HMAC and `NEHA_TRUSTED_PROXIES` of [Space](../space/design.md#the-listener). A request without both is refused before it reaches channel code.

The poller sends one inbound message with its connection id and a `command_id`. A repeated `command_id` records one Message and returns the first result.

A cold Space is woken before the message is forwarded. An owner Pod that does not hold the Space answers `421`, and the poller refreshes the owner once and retries once.

## Poller leases

A lease lasts 20 seconds and renews every 6 seconds. PostgreSQL decides expiry with `EXTRACT(EPOCH FROM now())`; a Pod's clock never decides it.

A Cluster deployment elects one Pod per connection with HRW over the active Pods. The elected Pod writes `poller_pod_id` and `poller_lease_until`, and only that Pod polls the connection.

A connection whose lease lapsed is claimed by the next elected Pod, which resumes from `sync_cursor`. A Local SQLite process polls every active connection without a lease; a PostgreSQL Standalone uses the same lease as a Cluster.

## Session Guard

The Session Guard owns one connection's token generation and serializes its requests. A request that loaded an older `token_generation` MUST NOT overwrite a newer token.

A `-14` answer or HTTP 401 sets `reauth_required` and stops the poll. HTTP 429 skips the proactive message and pauses the connection until `paused_until`.

A network error backs off at 2, 5, 15, 30, and 60 seconds. A successful request clears the backoff.

A failure changes no Run state. The Run keeps working or waiting in the Record, and a skipped delivery leaves no partial Message.

## Media and SSRF

The Space fetches every inbound attachment itself; the poller holds no File store. The download goes through the same URL policy as every channel request.

Every URL is HTTPS on a host below `*.weixin.qq.com` or `*.qq.com`. A URL that carries credentials, a fragment, or another host is refused before a request is sent.

The client disables redirects and follows the deployment's outbound egress policy (`NEHA_CHANNEL_WEIXIN_PROXY`, then `NEHA_OUTBOUND_PROXY`, then `allow_private_endpoints` and `NEHA_OUTBOUND_ALLOWLIST`). A deployment with `allow_private_endpoints = false` and no proxy refuses a host whose DNS answers a non-public address. A test build MAY allow an HTTP loopback target; no production build reaches one.

The inbound limit is 32 MiB after decryption. An attachment over the limit is refused and records no File.

Media bytes use the AES-128-ECB codec with PKCS7 padding before the CDN carries them. The media key travels with the channel message and never enters the Record.

## Lifecycle coupling

A lifecycle end removes the connection row, its sealed token, and its origin rows. The cleanup is idempotent, so a repeated fan-out finds nothing to remove.

Deleting the target Bot never points a connection at another Bot; the connection is revoked, as [product](product.md#connection-states) states.

## Record invariants

Channel state adds no Event kind, projection table, or command. `HOT_STATE_MANIFEST_VERSION` and the surface `PROTOCOL_VERSION` do not change.

A reader that does not know the channel sees the same Record and the same projections. A channel reply is an ordinary Message written by the target Bot.

## Configuration

| Variable | Meaning | Default |
| --- | --- | --- |
| `NEHA_CHANNEL_WEIXIN_ENABLED` | Whether the Deployment offers WeChat | `true`; `0`, `false`, `off`, or `no` turns it off |
| `NEHA_CHANNEL_WEIXIN_PROXY` | The egress proxy for channel requests | Falls back to `NEHA_OUTBOUND_PROXY` or direct egress; a configured proxy resolves the destination itself |

A Hosted Operator turns the channel off for the whole Deployment. The API then reports the channel as unavailable, and the client keeps the Settings entry and states that the channel is unavailable with no connect action.
