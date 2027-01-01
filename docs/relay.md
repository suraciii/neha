# Run a Neha Relay

A Neha Relay gives a Local Space a public HTTPS address of the form `https://<slug>.<relay-domain>`. The computer that runs the Space opens an outbound tunnel to the relay, so it needs no inbound port, no port forward, and no public IP address.

Self-hosting is the supported path for Neha Relay: pass the HTTPS URL of a relay you run (`--relay https://relay.example.com`). Neither the desktop app nor the CLI prefills a hosted relay address.

This guide deploys the relay with Docker Compose and Caddy, describes the `relay.toml` settings and invite tokens, shows a single-binary systemd service, and connects a computer with `neha serve --relay`. [Reach a Local Space from a phone or another computer](remote-access.md) covers the phone side and the QR connection.

## What you need

- A Linux server with a public IP address, Docker Engine, Compose v2, and ports 80 and 443 reachable from the internet.
- A domain whose DNS you control, such as `relay.example.com`.
- A build that includes `neha-relay` and `neha`; the release archive and the `ghcr.io/suraciii/neha-relay` image include the relay binary.

## Deploy with Docker Compose

The [deploy/relay](https://github.com/suraciii/neha/tree/main/deploy/relay) directory holds the template: `compose.yml`, `Caddyfile`, and `.env.example`.

### Point DNS at the server

Add two `A` records that point at the server's public IP address:

| Name | Type | Value |
| --- | --- | --- |
| `relay.example.com` | `A` | the server's public IP address |
| `*.relay.example.com` | `A` | the server's public IP address |

The first record serves the relay's own origin and its `/healthz` and `/v1/auth-info` endpoints. The wildcard record serves every computer's `https://<slug>.relay.example.com`.

### Start the stack

1. Copy the `deploy/relay` directory to the server and enter it.
2. Create the environment file from the template:

   ```bash
   cp .env.example .env
   ```

3. Edit `.env` and set `NEHA_RELAY_DOMAIN=relay.example.com` and a long random `NEHA_RELAY_TOKEN` (the template leaves it empty so an unedited copy refuses to start in token mode). For example, generate a token with:

   ```bash
   openssl rand -hex 32
   ```

   The template sets `NEHA_RELAY_IMAGE_TAG=latest`. Each Release publishes the relay image under an immutable version tag, and the newest Release promotes `:latest`; for production, pin an exact release version such as `2026.12.1`.

4. Start the relay and Caddy:

   ```bash
   docker compose up -d
   ```

5. Check the public origin:

   ```bash
   curl --fail https://relay.example.com/healthz
   ```

   The answer is `ok`. The relay also publishes its auth mode and domain:

   ```bash
   curl https://relay.example.com/v1/auth-info
   ```

   The answer is JSON that names the auth mode and the relay domain: `auth_mode` is `token` and `relay_domain` is `relay.example.com`.

6. Connect the computer with [Connect a computer](#connect-a-computer). The phone then opens `https://<slug>.relay.example.com`.

Caddy owns ports 80 and 443. The relay publishes no host port: Caddy reaches it on the Compose network at `relay:8080` and asks its internal listener at `relay:8081`.

### How Caddy gets certificates

[deploy/relay/Caddyfile](https://github.com/suraciii/neha/blob/main/deploy/relay/Caddyfile) uses Caddy's On-Demand TLS for `*.relay.example.com`. Before Caddy requests a certificate for a host, it asks:

```text
GET http://relay:8081/internal/allow-tls?domain=<slug>.<relay-domain>
```

The relay answers `200` only when that slug has an online tunnel, and `403` otherwise. This gives every connected computer an HTTPS certificate without a wildcard certificate, a DNS API token, or a custom Caddy build.

The relay's public listener is the default `0.0.0.0:8080`. Its internal listener is bound to `0.0.0.0:8081` inside the Compose network by `NEHA_RELAY_INTERNAL_LISTEN=0.0.0.0:8081` in `compose.yml`, and is never published on the host. The apex record `relay.example.com` gets its certificate through Caddy's usual ACME challenge, so ports 80 and 443 must stay open.

### Cloudflare DNS

If Cloudflare hosts the DNS records, set both `A` records to **DNS only** (grey cloud). A proxied record (orange cloud) terminates TLS at Cloudflare and prevents Caddy from obtaining its own on-demand certificates. The relay expects Caddy to terminate TLS and forward HTTP to `relay:8080`.

## Use an existing reverse proxy

You can put the relay behind Caddy, Nginx, or another proxy you already run, for example when you already hold a wildcard certificate for `*.relay.example.com`.

- Forward `<slug>.<relay-domain>` traffic to the relay's public listener, default `0.0.0.0:8080`; on the same host set `listen = "127.0.0.1:8080"` or keep port 8080 private, and preserve the original `Host` header, including its port when you test on one.
- Pass WebSocket upgrades and overwrite `X-Forwarded-For` with the connecting visitor's address.
- Set `trust_proxy = true` in `relay.toml` or `NEHA_RELAY_TRUST_PROXY=true`; leave it `false` when clients connect directly. A trusted proxy's `X-Forwarded-For` decides the per-address hourly byte cap.
- Keep the internal listener private. With a wildcard certificate, nothing needs `/internal/allow-tls`, so the default `127.0.0.1:8081` can stay on loopback. If your proxy uses Caddy's `on_demand_tls`, set its ask URL to `http://127.0.0.1:8081/internal/allow-tls` when Caddy runs on the same host.

Nginx needs the original host, the WebSocket upgrade, the client address, and an unbuffered upload path. Define the upgrade map in the `http` block:

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}
```

Then set these directives in the `server` or `location` block for the relay host:

```nginx
proxy_set_header Host $http_host;
proxy_set_header X-Forwarded-For $remote_addr;
proxy_http_version 1.1;
proxy_set_header Upgrade $http_upgrade;
proxy_set_header Connection $connection_upgrade;
client_max_body_size 110m;
proxy_read_timeout 3600s;
proxy_request_buffering off;
```

The 110m body limit leaves room for a 100 MB upload. The one-hour read timeout keeps long uploads and WebSockets open, and `proxy_request_buffering off` streams uploads to the relay instead of buffering them in Nginx.

## Configure relay.toml

`neha-relay` with no subcommand starts the server. `neha-relay serve [--config <PATH>]` starts the same server with an explicit configuration file.

The server resolves configuration in this order:

1. The `--config <PATH>` argument.
2. The `NEHA_RELAY_CONFIG` environment variable.
3. `relay.toml` in the current directory, when that file exists.
4. Environment variables only, when no configuration file is present.

`NEHA_RELAY_*` environment variables override values in `relay.toml`. A relative `auth.tokens_file` path resolves against the directory that holds `relay.toml`. The server reads configuration at startup; restart it after editing the file. Logs go to standard error through `tracing`, so container logs and `journalctl` show startup errors and listener addresses.

A complete example:

```toml
domain = "relay.example.com"
listen = "0.0.0.0:8080"
internal_listen = "127.0.0.1:8081"
trust_proxy = true

[auth]
mode = "token"
token = "replace-with-a-long-random-token"
# tokens_file = "tokens.toml"

[limits]
max_tunnels = 1024
max_streams_per_tunnel = 64
max_mb_per_address_per_hour = 512

[push]
enabled = false
```

| Key | Default | Environment override | What it controls |
| --- | --- | --- | --- |
| `domain` | required | `NEHA_RELAY_DOMAIN` | The relay domain as `host` or `host:port`; it is not a URL and carries no scheme or path |
| `listen` | `0.0.0.0:8080` | `NEHA_RELAY_LISTEN` | The public listener behind the TLS proxy |
| `internal_listen` | `127.0.0.1:8081` | `NEHA_RELAY_INTERNAL_LISTEN` | The internal listener for `/internal/allow-tls`; keep it off the public network |
| `trust_proxy` | `false` | `NEHA_RELAY_TRUST_PROXY` | Whether `X-Forwarded-For` from the public listener sets the visitor address |
| `auth.mode` | `"token"` | `NEHA_RELAY_AUTH_MODE` | `"token"` requires an invite token; `"off"` requires none and is only for local tests |
| `auth.token` | none | `NEHA_RELAY_TOKEN` | One operator invite token, used with `auth.mode = "token"` |
| `auth.tokens_file` | none | `NEHA_RELAY_TOKENS_FILE` | A `tokens.toml` file that holds several invite tokens |
| `limits.max_tunnels` | `1024` | `NEHA_RELAY_MAX_TUNNELS` | The most simultaneous tunnels the process holds |
| `limits.max_streams_per_tunnel` | `64` | `NEHA_RELAY_MAX_STREAMS_PER_TUNNEL` | The most simultaneous streams one tunnel may open |
| `limits.max_mb_per_address_per_hour` | `512` | `NEHA_RELAY_MAX_MB_PER_ADDRESS_PER_HOUR` | Hourly bytes one visitor address may move, in MiB; `0` disables the cap |
| `push.enabled` | `false` | `NEHA_RELAY_PUSH_ENABLED` | Serves the optional built-in Push Relay endpoints at `/api/push-relay/...` |

The domain must be a DNS host, optionally with an explicit port for a local test. Token mode refuses to start when neither `auth.token` nor `auth.tokens_file` is set. An unknown key or an invalid value refuses startup and names the setting.

`auth.mode = "off"` disables invite-token checks. Use it only on a loopback or trusted test network; never expose a relay with auth off to the internet. Enabling `[push]` requires `auth.mode = "token"`, because invite tokens identify channel owners and their five-channel quotas; the relay refuses to start with `push.enabled = true` and `auth.mode = "off"`.

The relay also limits each connection with a 20–30-second heartbeat, a 30-second timeout for response headers once the request body makes no further progress (with a 15-minute maximum total upload wait so a slow upload that keeps sending is not cut off while trickle connections stay bounded), a 10-second timeout for a blocked stream write, and a 300-second idle timeout. On shutdown it waits up to 5 seconds for active streams before closing them. A closed tunnel makes the computer reconnect automatically.

## Built-in Push Relay on the standalone relay

Setting `[push] enabled = true` (or `NEHA_RELAY_PUSH_ENABLED=true`) makes this relay also serve Neha's built-in Push Relay at `https://<relay-domain>/api/push-relay/...` with the same endpoints, request shapes, limits, status codes, and SSE keep-alive/shutdown behavior as a Hosted Deployment. While `push.enabled` is `false` (the default), those paths answer `404`.

The Push Relay stores only `aes128gcm` ciphertext: up to 16 KiB per push, at most 50 unacknowledged messages per channel, and at most 5 active channels per invite token. A channel idle for 30 days stops accepting pushes (`410 Gone`) and is ignored by stream/poll (`401`). Channel creation authenticates with an invite token from `relay.toml`/`tokens.toml` (`Authorization: Bearer <invite token>`), while stream, poll, ack, and body-token deletion use the per-channel credentials returned once at creation. The mailbox is **pure in memory**: channels, pending ciphertexts, and activity stamps are lost when the relay process restarts. Any Space still subscribed to a lost endpoint receives `404`/`410` from the relay and drops that subscription on its next delivery. Use a Hosted Deployment when pending ciphertexts must survive a restart.

A Local Space advertises a `relay_url` in `GET /api/push` only when `NEHA_PUSH_RELAY_URL=https://relay.example.com` (or `https://relay.example.com/api/push-relay`) is explicitly configured; `neha serve --relay` alone does not advertise a Push Relay URL because `[push]` is optional and off by default. On Android, open **App settings → Notifications → Custom Push Relay**, enter the relay address and an invite token from this relay, then enable **Built-in notifications** per Local or Direct Space. The phone creates a channel with that invite token and subscribes the Space to its `push_url`; notification delivery then uses the relay directly, so a Direct Space can receive background notifications without keeping its P2P connection open. The invite token is stored only in the app's private preferences; clearing **Custom Push Relay** removes the saved relay settings, disables Spaces subscribed through that custom relay, and best-effort deletes their relay channels and subscriptions.

## Invite tokens and several people

One invite token is enough for one person or one household. Set `NEHA_RELAY_TOKEN` in `.env` or `auth.token` in `relay.toml`. A single `NEHA_RELAY_TOKEN` allows two active tunnels; that limit is fixed. Each tunnel is one computer or Space using its stable slug.

For several people, use a `tokens.toml` file with one `[[tokens]]` entry per person. Each entry stores a label, the SHA-256 hash of the invite token, and its active tunnel limit, which defaults to `2`:

```toml
[[tokens]]
label = "alice"
sha256 = "4d8f883502cfde37ff4489e5effef1fad0c93e3fbd0daf9a8518349bbff1bb54"
max_active_tunnels = 2
```

Generate an entry and its plaintext invite token with `neha-relay token generate`. The command prints the plaintext token once and a `[[tokens]]` block that holds only the hash; append the block to `tokens.toml` and give the plaintext token to that person:

```bash
neha-relay token generate --label alice --max-active-tunnels 2
```

Use a nonempty label and set `--max-active-tunnels` to at least `1`. With `neha-relay` in a container, run the same command through Compose:

```bash
docker compose run --rm relay token generate --label alice
```

Mount the directory, not the single file. The relay reloads `tokens.toml` when its modification time changes, and an atomic save replaces the file's inode, which a single-file bind mount does not see. Docker also creates a directory when a bind-mounted file does not exist yet.

Then:

1. Put `tokens.toml` in `./config` beside `compose.yml` and append the printed `[[tokens]]` block to `./config/tokens.toml`.
2. Uncomment the `./config` volume mount in `compose.yml` so the directory appears at `/etc/neha-relay` inside the relay container.
3. Set `NEHA_RELAY_TOKENS_FILE=/etc/neha-relay/tokens.toml` in `.env`, and leave `NEHA_RELAY_TOKEN` empty.
4. Make the directory and file readable by the container's UID 10001. For example:

   ```bash
   sudo chown -R 10001:10001 ./config
   sudo chmod 0750 ./config
   sudo chmod 0640 ./config/tokens.toml
   ```

5. Recreate the relay with `docker compose up -d`.

The relay checks `tokens.toml` every five seconds and reloads it when the modification time changes. After a successful reload, new entries work immediately and removed tokens can no longer open tunnels. Removing a token also closes its Push Relay channels. If the file becomes unreadable or invalid, the relay refuses new token-based connections and Push Relay requests until it can reload the file. Existing tunnels stay open; restart the relay to disconnect them. Computers with valid tokens reconnect with the same slug.

Keep `tokens.toml` free of plaintext tokens: only the hash belongs in the file. Give the plaintext token to its owner once, over a channel you trust.

## Run the binary with systemd

The release publishes `neha-relay-v<version>-linux-x86_64.tar.gz` and `neha-relay-v<version>-linux-aarch64.tar.gz`, each with a `.sha256` checksum and a GitHub build provenance attestation. Each archive contains one `neha-relay` binary inside a `neha-relay-<version>-linux-x86_64/` or `neha-relay-<version>-linux-aarch64/` directory.

Install the binary for `x86_64`, or replace `x86_64` with `aarch64` on an arm64 host:

```bash
version=2026.12.1
curl -fLO "https://github.com/suraciii/neha/releases/download/v${version}/neha-relay-v${version}-linux-x86_64.tar.gz"
curl -fLO "https://github.com/suraciii/neha/releases/download/v${version}/neha-relay-v${version}-linux-x86_64.tar.gz.sha256"
sha256sum -c "neha-relay-v${version}-linux-x86_64.tar.gz.sha256"
tar -xzf "neha-relay-v${version}-linux-x86_64.tar.gz"
sudo install -m 0755 "neha-relay-${version}-linux-x86_64/neha-relay" /usr/local/bin/neha-relay
```

Put the configuration at `/etc/neha-relay/relay.toml` with `trust_proxy = true` when a local Caddy or Nginx terminates TLS, and set `internal_listen = "127.0.0.1:8081"` so Caddy on the same host can ask `/internal/allow-tls`. A unit keeps the process running as an unprivileged user:

```bash
sudo useradd --system --no-create-home --shell /usr/sbin/nologin neha-relay
sudo install -d -m 0750 -o root -g neha-relay /etc/neha-relay
```

The service reads its configuration and tokens as user `neha-relay`. Keep `/etc/neha-relay` at `0750 root:neha-relay`, and make `relay.toml` and `tokens.toml` readable by that user, for example `0640 root:neha-relay` or `0600 neha-relay:neha-relay`.

```ini
[Unit]
Description=Neha Relay
After=network-online.target
Wants=network-online.target

[Service]
User=neha-relay
Group=neha-relay
ExecStart=/usr/local/bin/neha-relay serve --config /etc/neha-relay/relay.toml
Restart=on-failure
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true

[Install]
WantedBy=multi-user.target
```

Caddy on the same host uses `on_demand_tls { ask http://127.0.0.1:8081/internal/allow-tls }` and `reverse_proxy 127.0.0.1:8080`. `journalctl -u neha-relay -f` shows the listener and relay diagnostics on standard error; raise `RUST_LOG=neha::relay=debug` for more detail.

## Connect a computer

On the computer that runs the Local Space, store the invite token in an owner-only file:

```bash
install -d -m 0700 ~/.config/neha
read -rsp 'Relay invite token: ' RELAY_TOKEN; echo
printf '%s\n' "$RELAY_TOKEN" > ~/.config/neha/relay-token
chmod 0600 ~/.config/neha/relay-token
unset RELAY_TOKEN
```

Start `neha serve` with the relay origin and that file:

```bash
NEHA_HOME=/srv/neha/home neha serve \
  --relay https://relay.example.com \
  --relay-token-file ~/.config/neha/relay-token
```

`NEHA_RELAY_URL` sets the relay origin and `NEHA_RELAY_TOKEN` supplies the token value through the environment. There is no `--relay-token` flag, so the token stays out of shell history and process arguments.

- The relay URL must be an `https://` origin with no path, query, fragment, or credentials. A bare host such as `relay.example.com` is treated as `https://relay.example.com`.
- `--relay official` is refused when no official relay is configured; pass your self-hosted relay URL instead.
- `--relay` is available only for a Local single-Space and cannot be combined with `--domain`, `NEHA_PUBLIC_URL`, or a non-empty `NEHA_TRUSTED_PROXIES`: the relay forwards the visitor address itself, so trusting forwarded headers would let the internet choose it.
- On first use the Space writes an Ed25519 key to `$NEHA_HOME/host/relay.key` with mode `0600`. Its public key derives the stable 16-character slug, so the computer keeps `https://<slug>.<relay-domain>` across restarts and relay changes. Neither `host/relay.key` nor the desktop app's `host/relay-token` is stored in the Space database or its backup (deployment backup skips both, and a forced restore keeps the target home's existing copies); keep them with the home.
- The Space keeps its loopback listener on `--port`. Start it with `--port 0` (the desktop app does) so the loopback port stays random while the external relay origin is fixed.

The Space prints its relay state on standard output and keeps the local loopback connection working:

```text
Relay status: connected https://<slug>.<relay-domain>
Relay status: disconnected
Relay status: auth_failed
```

`connected` means the relay accepted the token and the tunnel is up; the line names the external origin the Space serves. `disconnected` means the Space is retrying with backoff from 1 to 30 seconds. `auth_failed` means the relay returned `401` or `403`; the Space stops retrying until you fix the token and restart it.

In the Space, open **Settings → Account & security → Connect phone** (or **Settings → Devices & security → Connect phone** in a personal Local Space), or run `neha connect-qr`. The QR link uses the relay origin, so the phone opens `https://<slug>.<relay-domain>/connect?pair=<nonce>`. [Reach a Local Space from a phone or another computer](remote-access.md#connect-a-phone-with-a-qr-code) covers the approval steps.

In the desktop app, open the menu or tray menu and choose **Remote access settings…**, enable Remote Access, keep **Neha Relay** (the default; no official address is prefilled), enter this relay's URL (a bare hostname such as `relay.example.com` becomes `https://relay.example.com`) and invite token, and save. The app stores the token in `$NEHA_HOME/host/relay-token` with owner-only permissions, starts the Local Space with `--port 0` and the relay flags, and watches the `Relay status:` lines: it shows connecting, connected, reconnecting, or that the relay refused the token. After connected it probes `<slug>.<relay-domain>/healthz` for up to 15 seconds and shows **Show phone pairing QR** only when that probe succeeds; a failure names what to check (wildcard DNS, ports 80/443, the on-demand certificate, or the Cloudflare proxy mode) and keeps the QR hidden. Changing the relay address requires entering the new relay's invite token; a saved token can also be cleared explicitly. Opening **Advanced** switches to **Own HTTPS proxy** for Tailscale Serve or a reverse proxy. The relay and its TLS proxy see decrypted traffic and cookies, so use a relay you run or trust.

## Security and trust boundary

A Neha Relay is an L7 relay, not an end-to-end encrypted pipe. TLS ends at Caddy or your reverse proxy, so the proxy and the relay see decrypted HTTP requests and responses: paths, headers, cookies (including `HttpOnly` session cookies), and bodies. The relay then forwards HTTP/1.1 and WebSocket streams over the outbound WSS tunnel to the computer. The phone-to-proxy hop is still protected from network observers by HTTPS; it does not hide data from the operator of the relay or proxy.

With Caddy's On-Demand TLS, Caddy requests a certificate for each connected `<slug>.<relay-domain>` from a public ACME certificate authority. Public Certificate Transparency logs record every issued name, so a connected slug appears in public logs and can be read by anyone. The slug derives from the Space's public key, not from the invite token, so knowing it does not grant access; it does reveal that a Space exists at that hostname. Use a wildcard certificate with your own reverse proxy if slug names must stay out of public logs.

`HttpOnly` keeps cookies away from page JavaScript. It does not hide them from the relay or proxy that terminates TLS. A compromised or untrusted relay could read or replay a session cookie, so run your own relay or use one whose operator you trust. If a relay or proxy is compromised, sign out all sessions or change the password from a trusted client. The Space still verifies the `Host` against its relay origin and, with `NEHA_TRUSTED_PROXIES` empty in relay mode, ignores internet `X-Forwarded-For` headers when it counts sign-in attempts.

The relay keeps no database and does not store Space records, Files, messages, or credentials at rest. Its memory holds the live slug-to-tunnel map, hourly byte counters, and — only when `[push]` is enabled — hashed channel capabilities and unacknowledged ciphertexts; the default limits bound that memory and the server's bandwidth. The counters track at most 4096 visitor addresses per hour; at that cap, the oldest address's counter is evicted to make room, so a flood of addresses can reset one old counter but never refuses new visitors or grows memory. The relay holds the single `NEHA_RELAY_TOKEN` in its environment or `relay.toml`, and `tokens.toml` stores only SHA-256 hashes. Protect `.env` or `relay.toml` with mode `0600` where possible, keep `tokens.toml` readable only by the relay user, and never commit the plaintext token.

An invite token lets its holder open and keep tunnels through your relay. The single `NEHA_RELAY_TOKEN` is fixed at two active tunnels; each `tokens.toml` entry allows its `max_active_tunnels`, which defaults to `2`. Anyone with the token can consume its active tunnel slots until you remove the entry from `tokens.toml` or change `NEHA_RELAY_TOKEN`. Prefer one `tokens.toml` entry per person, so removing one token does not disconnect every other computer.

The relay's public listener carries plain HTTP and expects a TLS proxy in front. Do not publish port 8080 directly to the internet, and do not publish the internal listener on port 8081. Behind a proxy, keep `trust_proxy = true` only when the proxy overwrites `X-Forwarded-For` with the visitor's address; otherwise all visitors share one hourly byte budget.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| `Relay status: auth_failed` | The relay refused the invite token. Compare the token file or `NEHA_RELAY_TOKEN` with the relay's `NEHA_RELAY_TOKEN` or `tokens.toml` entry, then restart the Space. |
| `Relay status: disconnected` repeats | The computer cannot reach the relay origin. Check the URL and scheme, DNS, and port 443, and open `https://relay.example.com/healthz` from the computer. |
| A phone gets the offline or asleep `503` page | The computer is asleep, the Space is stopped, or the tunnel is still reconnecting. Wake the computer, start the Space, and retry. |
| The certificate for `relay.example.com` fails | Ports 80 and 443 must reach Caddy, and the apex `A` record must point at the server. With Cloudflare DNS, use DNS only (grey cloud). |
| A `https://<slug>.relay.example.com` certificate fails | Caddy's on-demand ask returned `403` because the slug has no online tunnel, or DNS lacks the wildcard `A` record. Check the relay's standard error logs and the wildcard record. |
| The relay container exits at startup | Read `docker compose logs relay`. Token mode needs `NEHA_RELAY_TOKEN` or `NEHA_RELAY_TOKENS_FILE`, and the domain must be a host without a scheme or path. With `NEHA_RELAY_TOKENS_FILE`, `tokens.toml` must exist and be readable by UID 10001. |
| The relay container starts, but `/healthz` fails | Caddy could not reach `relay:8080`. Check that both services share the Compose network and that Caddy serves the configured `NEHA_RELAY_DOMAIN`. |
| `--relay official` is refused | No official relay is configured. Pass your self-hosted relay URL, such as `--relay https://relay.example.com`. |
| `--relay` is refused beside `--domain` | A Space has one external origin. Use the relay or the proxy path, not both. |
| A token cannot add another computer | The token reached its active-tunnel limit: two for the single `NEHA_RELAY_TOKEN`, or the `max_active_tunnels` in its `tokens.toml` entry (default `2`). Restart or remove an unused computer, or generate another token. |
| Editing `tokens.toml` does not remove a live tunnel | Reloading affects new connections and Push Relay channels, not established tunnels. Restart the relay to drop connected tunnels; valid computers reconnect automatically. |
| WebSocket pages disconnect through your own proxy | The proxy must forward `Host`, `Upgrade`, and `Connection` to the relay's public listener. |


## Self-hosted P2P relay

Direct access (`neha serve --direct`) can use a relay you run for computers
that are not on one local network. This is a separate binary from the web
relay above: `neha-p2p-relay --config <p2p-relay.toml>` (feature
`relay-server`), with the example configuration (`p2p-relay.toml.example`) and
Docker Compose template (`p2p-relay.compose.yml`) in `deploy/relay/`.

The relay uses the iroh relay protocol and supports three access modes:

- `off` — no bearer credential; use only on a trusted network or behind your
  own access control.
- `token` — static bearer tokens from `access.tokens` or `access.token_file`;
  compare them in constant time and never log them. A Space started with
  `--direct-relay-token-file` uses the same token. Its pairing response sends
  that token to a successful peer over the encrypted stream, so the paired
  target keeps working; an unpaired machine must obtain the token itself
  (`NEHA_DIRECT_RELAY_TOKEN`) before it can reach a relay-only Space.
- `signed_ticket` — admit endpoints that present a credential signed by one of
  `access.trusted_space_keys` (Space endpoint ids). A connect code carries a
  10-minute bootstrap ticket for the first pair; the Space's pairing response
  gives the new peer a 30-day grant from the same signing key. The relay binds
  each credential nonce to the first endpoint, so the same endpoint may
  reconnect until expiry while another endpoint is refused. This is the
  recommended mode for a self-hosted direct relay.

A 30-day grant renews online. A Space that runs with a relay and no static
token issues a new 30-day grant ten days before its own grant expires and
switches to it in place, without a restart or an interruption of open streams.
A paired CLI, desktop app, Local Computer, or Android device does the same
when fewer than ten days remain on its saved grant: it asks the Space over
its direct connection, saves the new grant, and switches to it in place. The
relay needs no change for this; it admits the new grant by the same signature
and binds its nonce to the same endpoint. A failed renewal leaves the current
connection alone; the device tries again the next time it connects. A `token`
relay has no grant to renew: its static token is not renewed and stays the
same until you replace it.

Serve TLS from `[tls]` (`cert_path`/`key_path`, with the full chain in the
certificate file) and advertise `https://` origins in `relay_urls`. A private
CA is pinned by the Space with `--direct-ca-sha256 <64-hex>` (SHA-256 of the CA
certificate as the last certificate in the chain) and the matching client
target remembers the pin. In the desktop app, the same origin and fingerprint
go under **Relay for access away from home (Optional)**;
[Direct access](remote-access.md#direct-access) covers the steps.
QUIC address discovery uses UDP 443 by default; either grant
`CAP_NET_BIND_SERVICE`, bind an unprivileged port with `quic_bind_addr`, or
leave it off. The relay only relays packets and never claims a Space identity;
keep its host key and access list private.

Do not prefill an official relay: Neha ships no default direct relay, and
every deployment names the self-hosted origin it trusts.
