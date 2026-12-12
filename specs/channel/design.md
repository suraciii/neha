# Chat channel

[product.md](product.md) states observable Chat channel behavior. This page states runtime isolation, auxiliary storage, poller fencing, Session Guard, and egress boundaries.

## Authority

Owned by channel. Depends on [Space](../space/design.md) for storage, secrets, and HTTP boundaries, [Cluster](../space/cluster/design.md) for pod ownership, [Bot](../bot/design.md) for Run and Approval state, and [Notification](../messaging/notification/product.md#delivery) for fallback delivery.

## Laws

1. A Chat channel adds no Event kind, projection, command, or protocol version; `HOT_STATE_MANIFEST_VERSION` and `PROTOCOL_VERSION` remain unchanged.
2. The Record holds no channel protocol state, and replay rebuilds none of the four auxiliary tables.
3. The bot token exists only in `space_secrets`, sealed under the Space's master key with `space_scope` and secret name as associated data.
4. At most one eligible poller holds a connection lease at a time; fenced or draining Pods never claim or renew leases, and lease plus Pod identity guard every write.
5. Delivery failures and `reauth_required` or `disabled` states never fail a Run.
6. Every outbound channel request uses HTTPS on an allowed WeChat host with redirects disabled and honors the Deployment egress policy.

## Runtime and storage boundaries

- **Protocol isolation**: The channel protocol crate depends on no Space or Record types (`ChannelKind` is a closed enum). Local and Standalone poll all active connections while Cluster Pods poll only leased connections, reading rows and unsealing tokens offline without waking cold Spaces until a message arrives.
- **At-most-once claim**: Pollers claim each external message id before routing so replays skip silently. A crash between claim and delivery drops the message rather than acting twice.
- **Auxiliary storage**: Four non-projection auxiliary tables outside the projection manifest hold connections, inbound claims, persisted Approval tags, and Run origins (PostgreSQL prefixed with `space_id`). Connection deletion removes rows and sealed tokens atomically, preferring an orphan token over a tokenless row; `allow_all` command ids key by Approval id.

## Auth, QR, and inbound transport

- **Client auth and QR**: Browser Session cookies or CLI bearer tokens with Host and Origin checks authenticate channel management; responses MUST NOT expose bot or context tokens. Five-minute in-memory QR confirmation seals the token, upserts atomically, and increments `token_generation`; empty updates refuse and multi-field updates apply atomically.
- **Cluster inbound forwarding**: Only Cluster deployments expose internal channel-inbound forwarding (Local and Standalone return `404`), enforcing gateway HMAC and trusted proxies from [Space](../space/design.md#the-listener) before channel code runs. Forwards carry idempotent `command_id`, wake cold Spaces, and perform one owner refresh and retry on `421`.

## Poller leases and Session Guard

- **Leases and fencing**: Leases last 20 seconds and renew every 6 seconds using PostgreSQL server time, never Pod local clocks (Local SQLite polls unleased). Cluster elects one Pod per connection by HRW over active Pods with non-empty address; `poll_allowed` guards claims and renewals and releases leases immediately on drain.
- **Session Guard**: Serializes per-connection requests with monotonic `token_generation` so stale generations MUST NOT overwrite newer tokens. `-14`/401 sets `reauth_required` and stops polling, 429 skips and pauses, network errors back off 2/5/15/30/60 seconds, and outbound sends refuse `reauth_required` or `disabled`.

## Media, egress, and lifecycle

- **Media fetch and codec**: The Space fetches inbound attachments directly (pollers hold no File store), decrypting AES-128-ECB+PKCS7 up to 32 MiB decrypted without storing the media key.
- **Host allowlist**: Every channel URL MUST use HTTPS on `*.weixin.qq.com` or `*.qq.com` with redirects disabled and no credentials or fragments. Production builds and deep links reject loopback and `.localhost`.
- **Egress precedence**: Outbound requests follow channel proxy, global outbound proxy, then private-endpoint and allowlist policy. Invalid proxy URLs fail closed, and non-public DNS refuses without a proxy when private endpoints are disabled.
- **Lifecycle cleanup**: Deleting the target Bot or disabling WeChat revokes or reports unavailability idempotently ([product](product.md#connection-states)), leaving Record and projections unchanged for unaware readers.
