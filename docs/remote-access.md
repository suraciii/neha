# Reach a Local Space from a phone or another computer

A Local Space runs on your computer. You can keep using it on that computer and also reach it from a phone over HTTPS. This guide covers one Space on one computer; a deployment with several Spaces uses [Serve a Space on a domain](deploying.md). Neha serves both addresses at the same time, and the phone reaches the Space through a TLS proxy that you run.

This guide covers the proxy options, the `NEHA_TRUSTED_PROXIES` setting, the QR connection ceremony, and the failures you are likely to meet.

## Before you start

You need:

- A built Neha and its browser client; [Quick start](quickstart.md) builds both.
- A hostname for the phone to use, such as a Tailscale name or a domain whose DNS points at the proxy.
- A TLS proxy that can forward the original `Host`, the `Origin`, and WebSocket upgrades to `http://127.0.0.1:7337`.

## Set it up in the desktop app

The Neha desktop app configures the same two origins for you:

1. Open the Neha menu or tray menu and choose **Remote access settings…**. Only the app's trusted windows can change these settings; a Space page cannot.
2. Turn on **Remote access** and enter the external HTTPS address, such as `https://my-pc.tailnet.ts.net`.
3. Keep the port at `7337` unless another program uses it. Copy the reverse-proxy target and one of the tunnel commands from the dialog, then run the tunnel; the commands include the port you chose.
4. Save. The Local Space restarts on the fixed port. If the port is already in use, the app says so and asks you to choose another one; it never falls back to a random port silently.
5. Choose **Test connection**. A successful answer reports the latency. A failure names the cause: an invalid address, an invalid TLS certificate, a proxy that did not pass the original `Host` header, a timeout, or an address that does not answer.
6. Keep **Keep this computer awake while Remote Access is on** enabled so the phone keeps reaching the Space while the screen is off.

The menu then shows the state, such as `Remote access: On (127.0.0.1:7337)`, and offers **Connect phone…**, which opens the Local Space's Account settings and its QR dialog, and **Turn off Remote Access**.

## Start the Space from the terminal

Run `neha serve` with the loopback port and the external host:

```bash
NEHA_HOME=/srv/neha/home neha serve --port 7337 --domain phone.example.com --ui ui/dist
```

The command prints both addresses:

```text
Neha is listening on http://127.0.0.1:7337
Local browser: http://neha-<hash>.localhost:7337
Remote browser: https://phone.example.com
```

Keep the process running. `NEHA_PUBLIC_URL` names the same origin as a full URL:

```bash
NEHA_HOME=/srv/neha/home NEHA_PUBLIC_URL=https://phone.example.com neha serve --port 7337 --ui ui/dist
```

Startup refuses a value that is not a canonical HTTPS origin. That includes a value with a scheme other than `https`, a path, a query, a fragment, or credentials, and an origin equal to the loopback origin.

The loopback address always stays served. The external address is added beside it, not instead of it, so `Local Computer` pairing and the desktop app keep working on the computer.

## Put a TLS proxy in front

The Space listens on loopback only. The proxy owns the public connection and forwards to `http://127.0.0.1:7337`. Choose one of these options.

### Tailscale Serve

Enable HTTPS certificates once in the Tailscale admin console, then run:

```bash
tailscale serve --bg --https=443 http://127.0.0.1:7337
```

Pass the machine's Tailscale name as `--domain`, such as `my-pc.my-tailnet.ts.net`. Tailscale Funnel is not recommended: it publishes the Space to the whole internet, and the QR connection does not need that reach.

### Cloudflare Quick Tunnel

```bash
cloudflared tunnel --url http://127.0.0.1:7337
```

The command prints a random `https://….trycloudflare.com` address. Start the tunnel first, then start or restart the Space with that address as `NEHA_PUBLIC_URL`. A Quick Tunnel gets a new address each time it restarts, so use it for a temporary trial, not for an address a phone saves.

### Caddy

```bash
caddy reverse-proxy --from phone.example.com --to http://127.0.0.1:7337
```

Caddy obtains the certificate, preserves `Host`, and passes WebSocket upgrades. This is the simplest choice when you control DNS for the host.

### SSH reverse tunnel

When the Space's computer cannot accept an inbound connection, forward its listener to a server you control:

```bash
ssh -N -T -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 \
  -R 127.0.0.1:7337:127.0.0.1:7337 <user>@<host>
```

On that server, run a TLS proxy to its own `127.0.0.1:7337`, for example with the Caddy command above. The server's public host is the `--domain` the Space uses.

## Trust the proxy

Set `NEHA_TRUSTED_PROXIES` to the proxy's address so the Space counts each phone by its own address. A proxy on this machine can be named as `127.0.0.1,::1`:

```bash
NEHA_HOME=/srv/neha/home NEHA_TRUSTED_PROXIES=127.0.0.1,::1 \
  neha serve --port 7337 --domain phone.example.com --ui ui/dist
```

An untrusted or omitted value is the safe default. The Space then counts every request from the proxy's address, so one phone's failed sign-ins can exhaust the limit for every phone.

For a proxy on another machine, name its address or CIDR range instead of `127.0.0.1`. Clearing the desktop dialog's trusted proxy field trusts no proxy, which is the safe default when you do not know the proxy's address.

The proxy must overwrite `X-Forwarded-For` with the connecting client's address, not pass an upstream chain through. The Space counts a sign-in attempt by the final value only from a proxy named in `NEHA_TRUSTED_PROXIES`; a proxy that forwards a well-formed earlier header defeats that. [Terminate TLS](deploying.md#terminate-tls) shows the nginx headers that do this.

Name only a proxy you run. Never expose port 7337 to the network: the loopback listener is not a public endpoint, and every request that reaches it must arrive through the proxy.

## Two origins

A Local Space with remote access serves two browser origins:

| Origin | Address | Use |
| --- | --- | --- |
| Loopback | `http://neha-<hash>.localhost:<port>` | The desktop app, `Local Computer` pairing, and the computer itself |
| External | `https://<host>` | A phone or another computer through the proxy |

Both origins serve the same Space and its APIs. Each origin keeps its own browser cookie, so signing in on one does not sign in the other. Ordinary sign-out ends only the browser that asked; sign out everywhere, change the password, or revoke the Session to end it at the other origin as well.

The external origin never replaces the loopback origin. Keep the computer's own access working offline, and use the loopback address for `Local Computer` pairing.

## Connect a phone with a QR code

1. Sign in on the computer at the loopback address.
2. In the Local Space, open Settings → Personal → **Account & security** and choose **Connect phone**, or run `neha connect-qr` in a terminal. On a Hosted Space, the same control is under the Console's **Account & security**.
3. Scan the QR code with the phone's camera. The phone opens `https://<host>/connect?pair=<nonce>`.
4. Choose **Request a connection to this device** on the phone. The phone shows an eight-character code.
5. The computer shows the phone's name and the same code. Compare them, then choose **Approve**.
6. The phone finishes signing in. The new Session appears in the Account's Sessions list and can be revoked like any other.

The QR link lasts five minutes. A phone that cannot scan can open the external address and request a connection there. Approve its code by typing it in the computer's dialog or with `neha device approve <code>`.

A leaked link at most shows an attacker's request in the computer's dialog. It grants nothing without the approval.

### Connect from the terminal

`neha connect-qr` prints the link as a QR code and as text. It does not approve anything by itself: without `--watch`, approve the phone with `neha device approve <code>`. With `--watch`, the terminal waits for the phone, shows its name and code, and asks `Approve <client> (CODE)? [y/N]`; answer `y` to sign the phone in.

### Add the page to the home screen

After a phone connects, add the Space to the home screen for a full-screen window and notifications:

- On iPhone and iPad, open the page in Safari, tap Share, then Add to Home Screen.
- On Android, open the page in Chrome, open the menu, then tap Install app or Add to Home screen.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| `403` that names the Host | The proxy changed or dropped `Host`. Forward the original host unchanged. |
| `403` that names the Origin | The page's origin differs from the address the Space resolved. Open the external `https://` address and check that `--domain` names the same host. |
| The page loads, but sign-in fails | The proxy forwards plain HTTP or rewrites `Host`, so the browser's `Origin` does not match. Use the external HTTPS address; [Two origins](#two-origins) states the rule. |
| The browser warns about the certificate | The proxy serves a certificate for another host, or has no certificate yet. Request the certificate for the exact `--domain` host. |
| `neha connect-qr` says the Space has no remote address | Start the Space with `--domain` or `NEHA_PUBLIC_URL`, and restart it after a tunnel address changes. |
| The phone says the computer may be offline or asleep | The Local Space is not running or the computer slept. Open the desktop app or start `neha serve` again, then retry. |
| The phone's request never appears in the dialog | The QR link expired after five minutes, or the phone opened a link from an older run. Show a new QR code. |
