# Reach a Local Space from a phone or another computer

[English](remote-access.md) | [简体中文](zh-CN/remote-access.md)

A Local Space runs on your computer. You can keep using it on that computer and also reach it from a phone over HTTPS. This guide covers one Space on one computer; a deployment with several Spaces uses [Serve a Space on a domain](deploying.md). Neha serves both addresses at the same time, and the phone reaches the Space through one of three paths: Neha Relay, Tailscale Serve, or a reverse proxy you run.

This guide compares the paths, covers the `NEHA_TRUSTED_PROXIES` setting, the QR connection ceremony, and the failures you are likely to meet.

## Direct access

A Local Space enables Direct access by default, independently of Remote
Access. Another computer or the desktop app can pair with a one-time connect
code (`neha-connect/1:…`) or a link carrying that code as `#p2p=…`. The
desktop app accepts either in **Add a Space**; it starts a local `neha bridge`
child and loads the bridge's loopback origin, so the device reaches the Space
directly over your local network or Tailscale without opening a public web
origin or enabling Remote Access. The bridge's code, pairing state, and
session stay in private files and cookies for its exact loopback origin, with
each direct Space's cookies isolated in its own persistent Electron session
partition, and never appear on a command line or log. The desktop keeps one bridge per saved
direct Space, restarts it with the saved pairing when the Space opens after a
quit or bridge exit, and stops it when the Space is removed or the app quits.

To pair another device from the desktop app, open **Remote access settings…**
and, under the **Direct access** switch, choose **Connect a device** while the
Local Space is running. It opens the Local Space's **Account & security**
pairing view, which shows a QR code and the one-time connect code. Neither
Remote Access nor a web address is needed.

To use a self-hosted relay for direct access from another network, start the
Space with `neha serve --direct --direct-relay https://relay.example.com`
(with the relay's CA pin or token file as the relay requires), or fill in
**Relay for access away from home (Optional)** under the **Direct access**
switch in the desktop app. The relay URL is an `https://` origin and is passed
as `--direct-relay`. The optional CA fingerprint is the 64 hexadecimal digits
of the SHA-256 of the relay's CA certificate and is passed as
`--direct-ca-sha256`; it applies only while a relay URL is set, and clearing
the URL drops it. The desktop app passes no static token for this relay, so
the relay must run in `signed_ticket` mode and trust the Space's endpoint key.
The Space prints `Direct access: ready <slug>` once its peer endpoint is
reachable.

### Pair from the command line

On the Space's computer, generate a code for another machine:

```bash
neha connect-qr                 # QR and link or direct code; --watch waits
```

When the Space has both a web origin and direct access, the code is
`https://<web-host>/connect?pair=<nonce>#p2p=<direct-code>`; a browser ignores
the fragment and opens the web flow, while the Neha app reads `#p2p=`. With no
web origin, `neha connect-qr` prints the bare `neha-connect/1:…` code and, in
a terminal, a QR code of it: scan it with the Neha app on a phone, or paste
the code on another computer with `neha login --connect`. The bare code works
once and expires in ten minutes; run the command again for a new one. With no
web origin, `--watch` waits until the other device has paired, prints
`Connected.`, and exits; if the code expires first, it reports that instead.

On the other computer:

```bash
neha login --connect            # or: neha login --connect-stdin < code.txt
```

This pairs this machine, saves the stable peer origin and its direct target,
and every later CLI command starts a private local bridge automatically. To
add a Remote Local Computer instead, generate a direct code with
`neha computer pair-token --direct` (or **Generate direct code** under
**Add your own computer → Pair via command line**), then run `neha computer pair --connect` there; see
[Run a Local Computer](computer.md#pair-over-encrypted-direct-access).

### Self-hosted relay for direct access

A direct endpoint can use a relay when the two computers are not on one local
network:

```bash
neha serve --direct \
  --direct-relay https://relay.example.com \
  --direct-relay-token-file /run/secrets/neha-relay-token \
  --direct-ca-sha256 <64-hex-CA-SHA-256>
```

The token file and CA pin are optional. Without a token the Space uses
`signed_ticket` mode, the recommended mode for a self-hosted relay. A
short-lived signed bootstrap ticket admits the first pair and a 30-day grant
follows; the relay must trust the Space's endpoint key. `NEHA_DIRECT_RELAY`
and `NEHA_DIRECT_RELAY_TOKEN` are the environment equivalents for the relay
URL and static token. In the desktop app, the same relay and fingerprint go
under **Relay for access away from home (Optional)**; see
[Direct access](#direct-access). The Space's LAN and Tailscale hints remain
in the connect code, so a relay outage does not interrupt a direct LAN
session. The relay binary, configuration, TLS certificate, and deployment
steps are in [Run a Neha Relay](relay.md#self-hosted-p2p-relay).
[Run a Neha Relay](relay.md#self-hosted-p2p-relay).

A 30-day grant renews online, so a paired device does not pair again every
month. Ten days before its own grant expires, the Space issues a new 30-day
grant and switches to it in place, without a restart or an interruption of
open connections. A paired CLI, desktop app, Local Computer, or Android device
does the same when fewer than ten days remain on its saved grant: it asks the
Space over its direct connection, saves the new grant, and switches to it in
place. A failed renewal leaves the current session alone; the device tries
again the next time it connects. A static token has no grant to renew;
[Run a Neha Relay](relay.md#self-hosted-p2p-relay) describes both modes.

## Before you start

You need:

- An installed Neha with its bundled browser client; [Install Neha](install.md) covers the installation paths.
- A hostname for the phone to use, such as a relay subdomain, a Tailscale name, or a domain whose DNS points at the proxy.
- One way for the phone to reach the Space: a [Neha Relay](relay.md) you run or trust, Tailscale Serve, or a TLS proxy that forwards the original `Host`, the `Origin`, and WebSocket upgrades to `http://127.0.0.1:7337`.

## Choose a path

1. **Neha Relay** (recommended). The computer opens an outbound tunnel to a relay you self-host, and the relay gives it `https://<slug>.<relay-domain>`. The computer needs no inbound port, port forward, or public IP address. [Run a Neha Relay](relay.md) covers the server and the certificate; [Neha Relay](#neha-relay) covers the client.
2. **Tailscale Serve**. The phone and the computer join one tailnet, and Tailscale serves the Space on the computer's tailnet name. No public DNS or relay is needed.
3. **Generic reverse proxy**. A Caddy or Nginx proxy you run listens on the public HTTPS port and forwards to the Space's loopback listener. Use it when you already terminate TLS for other sites.

## Neha Relay

Self-hosting is the supported path for Neha Relay: pass the HTTPS URL of a relay you run (`--relay https://relay.example.com`). Neither the desktop app nor the CLI prefills a hosted relay address.

Store the relay's invite token in an owner-only file:

```bash
install -d -m 0700 ~/.config/neha
read -rsp 'Relay invite token: ' RELAY_TOKEN; echo
printf '%s\n' "$RELAY_TOKEN" > ~/.config/neha/relay-token
chmod 0600 ~/.config/neha/relay-token
unset RELAY_TOKEN
```

Start the Local Space with the relay origin and that token file:

```bash
NEHA_HOME=/srv/neha/home neha serve \
  --relay https://relay.example.com \
  --relay-token-file ~/.config/neha/relay-token
```

There is no `--relay-token` flag: on the command line pass the token's path with `--relay-token-file`. `NEHA_RELAY_URL` sets the relay origin and `NEHA_RELAY_TOKEN` supplies the token value directly through the environment, so the token stays out of shell history. The relay URL must be an `https://` origin; a bare host is treated as `https://relay.example.com`. `--relay` applies only to a Local single-Space and cannot be combined with `--domain`, `NEHA_PUBLIC_URL`, or a non-empty `NEHA_TRUSTED_PROXIES`. [Run a Neha Relay](relay.md) covers the relay server, the token file, and the trust boundary.

The Space prints its relay state on standard output:

```text
Relay status: connected https://<slug>.<relay-domain>
Relay status: disconnected
Relay status: auth_failed
```

`connected` names the external origin the Space serves. `auth_failed` means the relay refused the token; the Space stops retrying. `disconnected` means the Space is retrying with backoff. The loopback address keeps working in every state, and the QR dialog and `neha connect-qr` print the full relay address.

In the desktop app, open the menu or tray menu and choose **Remote access settings…**, enable Remote Access, keep **Neha Relay** (the default, with no official address prefilled), enter your relay URL (a bare hostname such as `relay.example.com` becomes `https://relay.example.com`) and invite token, and save. The app stores the invite token in `$NEHA_HOME/host/relay-token` with owner-only permissions, starts the Local Space with `--port 0` and the relay flags, and shows whether the relay is connecting, connected, reconnecting, or refused the token. After connected it probes the assigned relay address for up to 15 seconds; **Show phone pairing QR** appears only when that check succeeds, while a failure explains what to check instead of showing a dead QR code. Changing the relay address requires the new relay's invite token; a saved token can be cleared explicitly. Only the app's trusted windows can change remote access settings; a Space page cannot.

## Tailscale Serve

Enable HTTPS certificates once in the Tailscale admin console, then start the Space with the machine's Tailscale name as `--domain` and run Tailscale Serve:

```bash
NEHA_HOME=/srv/neha/home neha serve --port 7337 --domain my-pc.my-tailnet.ts.net
```

```bash
tailscale serve --bg --https=443 http://127.0.0.1:7337
```

Tailscale Funnel is not recommended: it publishes the Space to the whole internet, and the QR connection does not need that reach.

## Generic reverse proxy

Start the Space with the public host as `--domain` (or `NEHA_PUBLIC_URL` for a full HTTPS origin) and keep its listener on loopback. Then put a proxy in front of it that listens for that host on HTTPS.

Caddy obtains the certificate, preserves `Host`, and passes WebSocket upgrades:

```bash
caddy reverse-proxy --from phone.example.com --to http://127.0.0.1:7337
```

Nginx must forward the original host, the WebSocket upgrade, and overwrite `X-Forwarded-For` with the connecting address, and stream uploads. Define the upgrade map in the `http` block:

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}
```

Then set these directives in the `server` or `location` block for the Space:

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

The 110m body limit leaves room for a 100 MB upload. The one-hour timeout keeps long uploads and WebSockets open, and `proxy_request_buffering off` streams uploads to the Space instead of buffering them in Nginx.

Start the Space:

```bash
NEHA_HOME=/srv/neha/home neha serve --port 7337 --domain phone.example.com
```

The command prints both addresses:

```text
Neha is listening on http://127.0.0.1:7337
Local browser: http://neha-<hash>.localhost:7337
Remote browser: https://phone.example.com
```

Keep the process running. `NEHA_PUBLIC_URL` names the same origin as a full URL:

```bash
NEHA_HOME=/srv/neha/home NEHA_PUBLIC_URL=https://phone.example.com neha serve --port 7337
```

Startup refuses a value that is not a canonical HTTPS origin. That includes a value with a scheme other than `https`, a path, a query, a fragment, or credentials, and an origin equal to the loopback origin.

The loopback address always stays served. The external address is added beside it, not instead of it, so `Local Computer` pairing and the desktop app keep working on the computer.

To use a relay, keep **Neha Relay**, enter the relay URL and invite token, and save; the app keeps a loopback port and connects out, and a relay or TLS proxy sees decrypted traffic and cookies, so run your own or trust its operator. To use Tailscale Serve or a proxy instead, open **Remote access settings…**, enable Remote Access, choose **Own HTTPS proxy** under **Connection method** (**Relay service** is the default), and enter the external HTTPS address, such as `https://my-pc.tailnet.ts.net`. Keep the local port at `7337` unless another program uses it. For a proxy, the app restarts the Local Space on that fixed port; if the port is already in use, the app says so and asks you to choose another one, and never falls back to a random port silently. The **Keep this computer awake** switch described under [Keep the computer reachable](#keep-the-computer-reachable) keeps the phone reaching the Space while the screen is off. On macOS and Windows, closing the Neha window hides it to the menu bar or tray so the Local Space keeps running; quit Neha to stop it, or check **Quit when window closes**. The menu then shows the state and offers **Connect phone…**, which opens the Local Space's Account settings and its QR dialog, and **Turn off Remote Access**.

## Keep the computer reachable

The desktop app has two local power switches for this computer. Only the app's menu, tray menu, and launcher can change them; a phone or browser page shows the current state read-only under **Settings → Computers** and cannot turn either one on.

- **Keep this computer awake** prevents automatic sleep while the computer is plugged in and either Remote Access is serving a running Local Space or any paired Space is online on this computer. It is on by default, so a paired Space stays reachable even when Remote Access is off, and it pauses automatically on battery.
- **Keep desktop unlocked while plugged in** keeps the display from auto-locking while the computer is plugged in, so desktop apps remain available to a Bot working on this computer. It is off by default, pauses on battery, and only takes effect while plugged in. A manual lock (Win+L on Windows or Control-Command-Q on macOS) still locks the desktop immediately. Turn it on only in a private, trusted place.

While the display is being kept awake, the tray tooltip and the top of the menu say **Preventing auto-lock**. On battery the menu says **Paused on battery** until power is connected again.

## Trust the proxy

Set `NEHA_TRUSTED_PROXIES` on a Space behind Tailscale Serve or a reverse proxy you run, so the Space counts each phone by its own address. A proxy on this machine can be named as `127.0.0.1,::1`:

```bash
NEHA_HOME=/srv/neha/home NEHA_TRUSTED_PROXIES=127.0.0.1,::1 \
  neha serve --port 7337 --domain phone.example.com
```

An untrusted or omitted value is the safe default. The Space then counts every request from the proxy's address, so one phone's failed sign-ins can exhaust the limit for every phone.

For a proxy on another machine, name its address or CIDR range instead of `127.0.0.1`. Clearing the desktop dialog's trusted proxy field trusts no proxy, which is the safe default when you do not know the proxy's address.

The proxy must overwrite `X-Forwarded-For` with the connecting client's address, not pass an upstream chain through. The Space counts a sign-in attempt by the final value only from a proxy named in `NEHA_TRUSTED_PROXIES`; a proxy that forwards a well-formed earlier header defeats that. [Terminate TLS](deploying.md#terminate-tls) shows the nginx headers that do this.

A Space connected through a relay does not use `NEHA_TRUSTED_PROXIES`: the relay sends the visitor's address over the tunnel, and the Space accepts only its relay origin's `Host`. Leave `NEHA_TRUSTED_PROXIES` empty in relay mode.

Name only a proxy you run. Never expose port 7337 to the network: the loopback listener is not a public endpoint, and every request that reaches it must arrive through the proxy.

## Two origins

A Local Space with remote access serves two browser origins:

| Origin | Address | Use |
| --- | --- | --- |
| Loopback | `http://neha-<hash>.localhost:<port>` | The desktop app, `Local Computer` pairing, and the computer itself |
| External | `https://<slug>.<relay-domain>` or `https://<host>` | A phone or another computer through the relay or proxy |

Both origins serve the same Space and its APIs. Each origin keeps its own browser cookie, so signing in on one does not sign in the other. Ordinary sign-out ends only the browser that asked; sign out everywhere, change the password, or revoke the Session to end it at the other origin as well.

The external origin never replaces the loopback origin. Keep the computer's own access working offline, and use the loopback address for `Local Computer` pairing.

## Connect a phone with a QR code

1. Sign in on the computer at the loopback address.
2. In the Local Space, open **Settings → Account & security** (or **Settings → Devices & security** in a personal Local Space) and choose **Connect phone**, or run `neha connect-qr` in a terminal. On a Hosted Space, the same control is under the Console's **Account & security**.
3. Scan the QR code with the phone's camera. The phone opens `https://<host>/connect?pair=<nonce>`, where `<host>` is your relay subdomain or proxy host.
4. Choose **Request a connection to this device** on the phone. The phone shows an eight-character code.
5. The computer shows the phone's name and the same code. Compare them, then choose **Approve**.
6. The phone finishes signing in. The new Session appears in the Account's Sessions list and can be revoked like any other.

The QR link lasts five minutes. A phone that cannot scan can open the external address and request a connection there. Approve its code by typing it in the computer's dialog or with `neha device approve <code>`.

A leaked link at most shows an attacker's request in the computer's dialog. It grants nothing without the approval.

### Connect from the terminal

`neha connect-qr` prints the link as a QR code and as text. It does not approve anything by itself: without `--watch`, approve the phone with `neha device approve <code>`. With `--watch`, the terminal waits for the phone, shows its name and code, and asks `Approve <client> (CODE)? [y/N]`; answer `y` to sign the phone in.

### Add the page to the home screen

After a phone connects and is signed in, open the Space, then add it to the Home Screen for a full-screen window and notifications:

- On iPhone and iPad, open the Space in Safari, tap Share, then Add to Home Screen.
- On Android, open the Space in Chrome, open the menu, then tap Install app or Add to Home screen.

Add the Space itself, not the sign-in page. A multi-Space Deployment adds each Space from its own address: each installs as its own app, and on iPhone and iPad the icons can share one Home Screen folder. Do not add the Console at the Control Plane origin. On iPhone and iPad, Web Push works only from a Home Screen app (iOS 16.4 or later): open the Space from the Home Screen, then enable notifications in Settings → Preferences → Notifications. [Notifications](notifications.md) covers the steps.

The Home Screen name follows the Space name, which for a Local Space defaults to the computer name. On iPhone and iPad, iOS fixes the Home Screen name when you add the app. After you rename the Space, reload or reopen it, delete the old Home Screen icon, and add the Space again to update the name.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| `Relay status: auth_failed` | The relay refused the invite token. Check the token against the relay's `NEHA_RELAY_TOKEN` or `tokens.toml` entry. |
| `Relay status: disconnected` repeats | The computer cannot reach the relay origin. Check the URL, DNS, port 443, and `https://relay.example.com/healthz`. |
| `403` that names the Host | The proxy changed or dropped `Host`. Forward the original host unchanged. |
| `403` that names the Origin | The page's origin differs from the address the Space resolved. Open the external `https://` address and check that `--domain` names the same host. |
| The page loads, but sign-in fails | The proxy forwards plain HTTP or rewrites `Host`, so the browser's `Origin` does not match. Use the external HTTPS address; [Two origins](#two-origins) states the rule. |
| The browser warns about the certificate | The proxy serves a certificate for another host, or has no certificate yet. Request the certificate for the exact `--domain` host. |
| A relay subdomain shows a certificate warning or `503` | The relay answered `403` to Caddy's on-demand ask because no tunnel is online, or DNS lacks the wildcard `A` record. See [Run a Neha Relay](relay.md#troubleshooting). |
| `neha connect-qr` says the Space has no remote address | The Space has neither Direct access nor a web address. Start it with `--direct`, or with `--relay`, `--domain`, or `NEHA_PUBLIC_URL`, and restart it after a tunnel address changes. |
| The phone says the computer may be offline or asleep | The Local Space is not running or the computer slept. Open the desktop app or start `neha serve` again, then retry. |
| `--relay official` is refused | No official hosted relay is configured; pass your self-hosted relay URL instead. |
| The phone's request never appears in the dialog | The QR link expired after five minutes, or the phone opened a link from an older run. Show a new QR code. |
