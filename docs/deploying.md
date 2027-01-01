# Serve a Space on a domain

A Space runs as a Local Space on the computer where the desktop app starts it, or as a Hosted Space on a server. This guide deploys a Hosted Space, so every command that starts the Space below sets `NEHA_DEPLOYMENT_MODE=standalone`.

A Space listens on loopback on the machine that runs it. A Hosted Space needs a TLS proxy in front of it and a public origin named with `--domain` or `NEHA_DOMAIN` (a host with an optional port), or with `NEHA_PUBLIC_URL` (a full `https://` origin).

A Local Space also accepts an external HTTPS origin beside its loopback origin. [Reach a Local Space from a phone or another computer](remote-access.md) covers that path; [Run a Neha Relay](relay.md) covers reaching it without a public port. A Hosted single-Space Deployment offers the same QR connection from the Console's **Account & security** page: the phone opens the public origin's `/connect` page and a signed-in computer approves its code.

The proxy is the only public port. The Space never opens one itself.

This guide runs the Space directly on the host, with its Hosted Computers in the Space process. To run the Space, its Caddy proxy, and one Worker per Hosted Computer under Docker Compose instead, see [Run a Space in containers](container.md).

## Requirements

- A machine that runs the Space.
- A domain whose DNS points at that machine.
- A TLS proxy. This guide uses Caddy; another proxy works when it preserves `Host` and passes WebSocket upgrades.
- The built browser client. [Quick start](quickstart.md) builds it with `pnpm --dir ui build`.

## Start the Space

Run the Space with its home, its client, and the domain users reach:

```bash
NEHA_HOME=/srv/neha/home NEHA_DEPLOYMENT_MODE=standalone neha serve \
  --domain neha.example.com \
  --ui ui/dist
```

The command prints the loopback address, the public origin, and a one-time setup link on the domain:

```text
Neha is listening on http://127.0.0.1:7337
Setup: https://neha.example.com/setup#<secret>
Open in a browser: https://neha.example.com
```

Keep the process running. A full origin does the same through the environment:

```bash
NEHA_DEPLOYMENT_MODE=standalone NEHA_PUBLIC_URL=https://neha.example.com neha serve --ui ui/dist
```

A service manager keeps the process running:

```ini
[Unit]
Description=Neha Space
After=network-online.target

[Service]
User=neha
Environment=NEHA_HOME=/srv/neha/home
Environment=NEHA_DEPLOYMENT_MODE=standalone
Environment=NEHA_TRUSTED_PROXIES=127.0.0.1
ExecStart=/usr/local/bin/neha serve --domain neha.example.com --ui /srv/neha/ui/dist
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

## Terminate TLS

Point Caddy at the loopback port:

```caddyfile
neha.example.com {
    reverse_proxy 127.0.0.1:7337
}
```

Caddy obtains a certificate, preserves `Host`, forwards WebSocket upgrades, and sets the client address in `X-Forwarded-For`. Name the loopback proxy explicitly with `NEHA_TRUSTED_PROXIES=127.0.0.1` (the `Environment` line above); an unnamed peer is never trusted, even on loopback.

For nginx, define the upgrade map in the `http` block and set these headers on the same origin:

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}

# In the server or location block:
proxy_set_header Host $http_host;
proxy_set_header X-Forwarded-For $remote_addr;
proxy_http_version 1.1;
proxy_set_header Upgrade $http_upgrade;
proxy_set_header Connection $connection_upgrade;
client_max_body_size 110m;
proxy_read_timeout 3600s;
proxy_request_buffering off;
```

The built-in Push Relay streams Server-Sent Events at `/api/push-relay/stream`
for up to four minutes between keep-alives. Serve that path with response
buffering off and a read timeout longer than four minutes: Caddy's default
`reverse_proxy` already does both; for nginx add a dedicated location with
`proxy_buffering off;` and keep `proxy_read_timeout` above `240s`. Kubernetes
Ingress controllers that buffer responses need the equivalent annotation on
that path. The Space itself already sends `Cache-Control: no-cache` and
`X-Accel-Buffering: no`.

Overwrite `X-Forwarded-For` with the client address at the proxy. The Space reads the final value only from a proxy named in `NEHA_TRUSTED_PROXIES`. Name the proxy as a comma-separated list of addresses, CIDR ranges, or hostnames; a hostname is resolved once at start, so give the proxy a stable address or restart the Space after replacing it. A proxy that connects over loopback must be named too — use `127.0.0.1` or `::1` — because a process on the Space's machine, including a sandboxed one, shares that peer address and must not choose the client address a sign-in attempt counts against. The forwarded chain is single-hop: the proxy must overwrite `X-Forwarded-For`, or write its final value from the request's TCP peer. The Space cannot tell who wrote a well-formed value, so a proxy that only passes an earlier header through defeats this check. The public origin declares that TLS proxy; keep the Space's own listener on loopback or a private network so nothing reaches it directly.

Set `NEHA_DEPLOYMENT_MODE=cluster` for the Cluster listener policy. That mode rejects proxy hostnames in `NEHA_TRUSTED_PROXIES`; use IP addresses or CIDR ranges. Only Cluster serves `/internal` and `/internal/*`; a Local or Standalone Space answers `404` for the whole tree.

Set `NEHA_GATEWAY_SECRET` to authenticate an internal Gateway. The Gateway sends `X-Neha-Gateway-Signature: t=<unix-seconds>,v=<hex-hmac-sha256>`. The HMAC-SHA256 input is `<method> <path-and-query>\n<t>\n<host>`, and the Space accepts timestamps within 30 seconds. With this setting, only a correctly signed request from a configured proxy range can supply `X-Forwarded-For` or reach `/internal/*`. Worker Computer channels never use forwarded addresses.

Both Standalone and Cluster deployments require a PostgreSQL `NEHA_DATABASE_URL` (SQLite is reserved for Local single-machine mode). A Cluster deployment also requires an S3 File store (`NEHA_STORAGE_*`, `host/config.toml`, or `config.toml`) and a KEK. Set `NEHA_KEK` to 32-byte base64url or hex, or set `NEHA_KEK_FILE` to a raw 32-byte owner-only file. A missing or invalid KEK refuses the start before the listener opens. A Standalone deployment can use local File storage and an optional KEK envelope; without a KEK, each Space keeps its own `secrets/master.key`; `NEHA_MASTER_KEY` is not read. See [Use PostgreSQL](storage.md#use-postgresql) and [Seal the Space master key](storage.md#seal-the-space-master-key).

A Kubernetes deployment supplies `NEHA_KEK` through a Secret `envRef`. Do not point `NEHA_KEK_FILE` at a projected Secret volume, because its file paths are symlinks.

Check the public origin:

```bash
curl --fail https://neha.example.com/healthz
```

The answer is `ok`.

## Join and install

Open the setup link on the phone. The first User supplies an email, display name, and password, and becomes the Space Owner and Operator while setup creates the default Space.

A published build needs no toolchain; [Install Neha](install.md) compares the release paths.

Then install the client from the same URL:

Neha for Android installs from a signed APK rather than the browser;
[Use Neha on Android](android.md) covers the app. The client also installs as a
browser web app from the Space's public origin:

| Device | Install |
| --- | --- |
| iPhone, iPad | Sign in and open the Space in Safari, tap Share, then Add to Home Screen. |
| Android browser | Sign in and open the Space in Chrome, open the menu, then tap Install app or Add to Home screen. |
| Desktop | Sign in and open the Space, then use the install icon in the browser's address bar. |

On a multi-Space Deployment, sign in and open the Space at its own address before you add it. Do not add the Console at the root domain or a sign-in page to the Home Screen; add each Space separately. Each added Space opens as its own app, and on iPhone and iPad the apps can share one Home Screen folder. Each Space keeps its own session, cookies, and notifications. [Host many Spaces on one deployment](multi-space.md) covers the root domain and Space addresses.

An installed client opens in its own window. It keeps its shell when the Space cannot be reached and offers to retry; it holds no Messages offline. A new build is used the next time the client opens.

On iPhone and iPad, iOS fixes the Home Screen name when you add an app. After you rename a Space, reload or reopen it, delete the old Home Screen icon, and add the Space again to update the name.

The CLI signs in to the same origin, and its commands use `wss://`:

```bash
neha login --url https://neha.example.com --name ada@example.com
```

Notifications are available in an installed browser client on the public HTTPS origin. On iPhone and iPad, install the client first: Web Push works only in a Home Screen app (iOS 16.4 or later). Open the Space from the Home Screen, then enable notifications; with several Spaces, add each Space and enable notifications in each app separately. The Space needs outbound HTTPS to reach the browser vendor's push service. [Notifications](notifications.md) covers enabling, muting, desktop activity, the outbound proxy variables, and what the push service can see.

## Other ways to terminate TLS

- **Tailscale.** Run `tailscale serve --bg 7337`, and pass `--domain <machine>.<tailnet>.ts.net`.
- **Another proxy.** Forward the public `Host` and the WebSocket upgrade to `127.0.0.1:7337`. Keep that port off the public network.

## Sign in with an external provider

A Hosted Deployment can sign Users in with an external identity provider
instead of, or beside, a password. Add an `[auth]` table to
`$NEHA_HOME/host/config.toml`:

```toml
[auth]
password_login = true

[[auth.providers]]
id = "google"
kind = "google"
client_id = "1234567890-abc.apps.googleusercontent.com"
client_secret_env = "NEHA_AUTH_GOOGLE_SECRET"
```

Set `NEHA_AUTH_GOOGLE_SECRET` in the environment of the `neha serve` process;
the file names the variable and never holds the secret. Register
`https://neha.example.com/api/host/oauth/google/callback` as the redirect URI at
the provider, using the same public origin. Restart the Space after changing the
file.

A Local Space refuses `[auth]` provider configuration. [Host many Spaces on one deployment](multi-space.md#external-sign-in)
covers every preset, the self-hosted OIDC issuers, email-domain limits, and
turning password sign-in off.

## Operate

- **Address.** `NEHA_DEPLOYMENT_MODE=standalone` runs one unified single-Space Deployment on one public origin. `--domain` takes the host only, such as `neha.example.com` or `neha.example.com:8443`; `NEHA_PUBLIC_URL` takes the full `https://` origin. A scheme or path passed to `--domain` is refused. Use `--multi-space` only when the Deployment needs Space subdomains.
- **Health.** `GET /healthz` answers `ok` on the public origin.
- **Upgrade.** Replace the binary and the built client, then restart the Space. [Upgrade a Space](upgrading.md) covers the backup, the schema migration, and the version check. Open clients load the new build on their next open.
- **Backup.** Stop the Deployment and run `neha deployment backup` before an upgrade; [Upgrade a Space](upgrading.md#back-up-the-deployment) covers the snapshot, `verify`, and `restore`. Keep each Space's master key or the deployment KEK with the home, and copy the objects in an S3-compatible File store separately; [Storage](storage.md#backup) covers the File store. A KEK-enabled Standalone or Cluster restore needs the same KEK. The same homes hold sealed notification keys and device subscriptions, so a backup restores notifications too.
- **Notifications.** The Space reaches each browser's push service over outbound HTTPS, directly or through a configured outbound proxy. A Host also serves a built-in Push Relay at `/api/push-relay` on its public HTTPS origin, on by default (`NEHA_PUSH_RELAY_ENABLED=0` turns it off), and a Space advertises it as `relay_url` in `GET /api/push`. In a Cluster Deployment, `NEHA_PUSH_RELAY_INTERNAL_URL` lets the Space deliver to that relay over a private address. A phone must install the browser client from the public origin; on iOS and iPadOS, Web Push works only from the Space's Home Screen app. See [Notifications](notifications.md#built-in-push-relay).
- **Logs.** The Space writes JSON diagnostics to stderr; read them from the service manager, for example `journalctl -u neha -o cat | jq .`. [Diagnostics](diagnostics.md) covers `NEHA_LOG`, the fields, and the report a failed start leaves.

### Computer update sources

The Space gives Local Computers a same-origin update path. By default it fetches the official release for the Space's version from the official release feed — GitHub Releases, or the official CDN at `https://dl.neha.bot/releases` in official builds — verifies the signed manifest and archive digest, and caches the verified bytes on Pod-local disk. An Operator can prefer a releases directory or a mirror, or explicitly allow the Space's own executable.

| Variable | Value | What it controls |
| --- | --- | --- |
| `NEHA_COMPUTER_RELEASES_DIR` | Directory path | Preferred local source containing `manifest.json`, `manifest.json.sig`, and the release archives. |
| `NEHA_COMPUTER_UPDATE_PUBKEY` | Ed25519 public key in base64url or hex | Key for operator manifests. Set it on the Space and each Computer installing those releases; official upstream always uses the built-in key. |
| `NEHA_COMPUTER_UPDATE_UPSTREAM` | Release base URL | Mirror of official signed releases. The default is the build's official release base URL (`https://dl.neha.bot/releases` in official builds, otherwise `https://github.com/suraciii/neha/releases`), with `/download/v{version}` and the Space's version substituted. |
| `NEHA_COMPUTER_ALLOW_TRUSTED_SPACE_BUILD` | Exactly `1` | Allows the Space's own executable as a last source, only for Computers with the same target triple as the Space. |
| `NEHA_COMPUTER_UPDATE_CACHE_DIR` | Directory path | Verified artifact cache. The default is `$NEHA_HOME/computer-updates/artifacts`. |

The sources are tried in this order: operator releases directory, official upstream, then the allowed Space build. Upstream URLs must use HTTPS, including loopback addresses. Plain HTTP exists only in test fixtures and cannot be enabled through production configuration. Every redirect follows the Deployment's outbound policy, and client credentials are never forwarded.

Computers installing operator-signed releases need the same `NEHA_COMPUTER_UPDATE_PUBKEY` in their daemon environment. Without it, the Computer verifies operator manifests with Neha's official key and refuses an operator signature. A configured key that is invalid refuses the update instead of falling back.

The cache has a 1 GiB LRU limit and shares one background fill per artifact. A cold official or trusted Space build manifest, or an uncached artifact, answers `202 Accepted` with an empty body and `Retry-After: 3`; the Computer polls until verified bytes are ready. Control requests for manifests, signatures, and Desktop feed documents have a 12-second total timeout and return a structured `503` when it expires. Artifact bodies download in the background with a 15-minute budget. While a fill is running or its failure cooldown is active, the artifact route keeps returning `202` and the client polls; those waits do not become `503` responses. The Space never serves an archive before its digest matches the verified release manifest.

The client allows 10 minutes for manifest warmup and 20 minutes for artifact warmup, then up to 10 minutes waiting for idle and 15 minutes for the body. The Space's 60-minute no-progress budget covers this roughly 55-minute path plus the restart handshake.

The Space's own build has no official or operator signature. It is refused unless the Computer's owner explicitly trusts it with `neha update --trust-space-builds`, `NEHA_COMPUTER_TRUST_SPACE_BUILDS=1`, or `trust_space_builds: true` on that Space's `computer.json` entry. The update must also pin the archive's SHA-256 digest. Enabling `NEHA_COMPUTER_ALLOW_TRUSTED_SPACE_BUILD=1` on the Space does not grant that trust remotely.

Computer update requests authenticate with the Computer's bearer token or an owner's Space Session. The Space refuses a Desktop update when the verified release has no usable feed and installer. Desktop downloads use a short-lived HMAC ticket derived from the Space's secret and bound to the expected package SHA-256; Electron never receives the Computer bearer token. The shell sends the ticket only in the `Authorization` header and never logs it. The ticket is a 15-minute capability bound to the update request and an exact filename-to-SHA-256-and-size allowlist. It can be replayed within that window and is not consumed by one download. A Space-feed package is offered for installation only after its SHA-256 passes. If a request reaches the Desktop shell without both bindings, it uses its ordinary official update feed.

### Client app downloads

The Deployment tells the browser client which desktop and Android installers it offers. By default a released build links the exact official release for its own version, and a development build links only the releases page. A Deployment that serves users who cannot reach GitHub can host the installers itself.

| Variable | Value | What it controls |
| --- | --- | --- |
| `NEHA_CLIENT_DOWNLOADS_DIR` | Directory path | Serves the installers from this directory on the Deployment's own origin, under `/downloads/`. Only the files present are offered, so an air-gapped Deployment never links GitHub. Standalone and Local only. |
| `NEHA_CLIENT_DOWNLOADS_BASE_URL` | HTTPS base URL | Points at a mirror or CDN base URL instead. The Deployment appends each version-stamped filename. Works on Cluster deployments, which own no local volume. |
| `NEHA_CLIENT_DOWNLOADS_VERSION` | CalVer version | The version a mirror serves. Defaults to the running build's version; required on a source build, which has no published release. |
| `NEHA_CLIENT_DOWNLOADS_PLATFORMS` | Comma-separated slots | Limits a mirror to `macos-arm64`, `windows-x64`, and/or `android`. The default offers every slot. |
| `NEHA_CLIENT_DOWNLOADS_MODE` | Exactly `off` | Hides every native installer and every external release link. The browser client still explains how to install the web app. Remove the directory or base URL first: this beside either of them refuses startup, so a switch flipped back off never leaves a stale path configured. |

The directory form needs the exact version-stamped filenames the release pipeline publishes: `Neha-{version}-mac-arm64.dmg`, `Neha-Setup-{version}.exe`, and `Neha-{version}-release.apk`. A file dropped in later is picked up within half a minute without a restart. Symlinks, directories, and any other name are ignored, so a path outside the directory is never reachable.

Downloads are public: a phone that scans an install QR code carries no Session, and the browser client's "install, then sign in" flow depends on that. Each file is served with an immutable cache header, an entity tag, and byte-range support so an interrupted download resumes. The Android short link `/downloads/android` redirects to the newest package the Deployment holds, so a printed QR code survives a release.

Startup refuses a directory and a base URL together, a directory on a Cluster deployment, a directory that does not exist, a base URL that is not HTTPS without userinfo, query, or fragment, an unknown platform name, and an unknown mode. It never falls back from one source to another, so an air-gapped Deployment cannot leak an external link.

#### Fill a hosting directory from a release

`neha deployment downloads sync` fills that directory from a published release, verifying every byte against the release's manifest before moving it into place:

```bash
neha deployment downloads sync --dir /data/downloads --channel stable
```

| Flag | What it does |
| --- | --- |
| `--dir` | The hosting directory to fill. It must already exist. |
| `--version` / `--channel` | Which release to fetch. The default is this binary's version; `stable` follows the newest Stable release, and `beta` the newest Beta or Stable, whichever is newer. |
| `--platforms` | Limits the fetch to the slots you distribute. |
| `--upstream` | The releases host to fetch from. The default is the official one. |
| `--keep-old` | Keeps every earlier version. Without it, an older build of the same slot is removed once the new one is verified. |
| `--multi-space` | Declares the Deployment serves many Spaces, as `neha serve --multi-space` does. A multi-Space Deployment refuses private endpoints by default, so pass this (or set `NEHA_MULTI_SPACE=1`) or the sync's egress is wider than the Deployment's. |

Each file downloads to a temporary name inside the directory, is checked for its exact SHA-256 and size, and only then replaces the old one. A failed check leaves the previous file in place and removes the partial download. Every redirect is checked against the Deployment's outbound policy, and one file is capped at 512 MiB.

The command verifies `manifest.json` against `manifest.json.sig` using the built-in official release Ed25519 public key before downloading any installer, and binds every downloaded file to the SHA-256 and size that signed manifest names. If `manifest.json` or `manifest.json.sig` is missing, malformed, mismatched in version, or fails signature verification, the command fails closed without writing any installer or falling back to unsigned metadata.

Point `NEHA_CLIENT_DOWNLOADS_DIR` at the same directory to serve what the command fetched. The installers can share a directory with `NEHA_COMPUTER_RELEASES_DIR`, which reads the same signed `manifest.json`; the command fills only the installers, so keep that directory's `manifest.json` and `manifest.json.sig` in place (or regenerate them from the release) rather than letting the command manage them.

### Official update feeds and Nightly

Official clients update from official feeds by default, independent of the Space they connect to. Desktop and Android Release builds use the official release feed, published on GitHub Releases and served through the official CDN at `https://dl.neha.bot/releases`; Nightly desktop builds use the official Nightly feed at `https://dl.neha.bot/nightly/`; and containers pull `ghcr.io/suraciii`. A self-hosted Deployment does not need to run its own update feed; [Install Neha](install.md#self-hosting-and-update-feeds) lists the mirroring options.

With `NEHA_IMAGE_REGISTRY` or Kustomize image overrides, mirror every image the stack uses on the same tag, including `neha-worker`. `neha deployment downloads sync` mirrors Release and Beta installers, not Nightly.

To run a self-hosted Nightly deployment, set `NEHA_IMAGE_TAG=nightly` (or pin `nightly-YYYYMMDD-g<sha7>`) on `linux/amd64`, back up, and pull `neha-worker:nightly` explicitly. Install Neha Desktop from the official Nightly feed at `https://dl.neha.bot/nightly/` (see [Release channels](install.md#release-channels) for how to find the current installer); it follows that feed automatically. For an independent CLI or Local Computer paired to a Nightly Space, set `NEHA_COMPUTER_ALLOW_TRUSTED_SPACE_BUILD=1` on the Space and opt in with `neha update --trust-space-builds`, `NEHA_COMPUTER_TRUST_SPACE_BUILDS=1`, or `trust_space_builds: true`.

Fully offline intranets cannot reach the official Nightly feed. Use Release images with `NEHA_CLIENT_DOWNLOADS_DIR`, `NEHA_COMPUTER_RELEASES_DIR`, and a private container registry instead.

## Work limits

`$NEHA_HOME/spaces/<space_id>/config.toml` configures one Space's work limits in its `[limits]` section. All keys are optional, and an absent file or section uses the defaults.

```toml
[limits]
run_wall_clock = "24h"
run_max_actions = 2000
max_concurrent_runs_per_bot = 3
max_concurrent_subagents = 4
max_subagent_depth = 1
max_subagent_deliveries = 8
subagent_wall_clock = "24h"
subagent_max_actions = 1000
max_space_file_bytes = 0
automations_per_bot = 50
automations_concurrent = 3
automations_per_hour = 60
automation_wall_clock = "1h"
automation_max_actions = 200
automation_auto_pause_failures = 5
max_thread_handoffs = 8
unattended_expiry = "30m"
```

| Key | Default | Allowed value | What it controls |
| --- | --- | --- | --- |
| `run_wall_clock` | `"24h"` | Duration from 1 minute through 30 days | Wall-clock limit for every Run |
| `run_max_actions` | `2000` | Integer from 1 through 100,000 | Action limit for every Run |
| `max_concurrent_runs_per_bot` | `3` | Integer from 1 through 64 | Concurrent Main-lane Runs one Bot may execute across Chats, Groups, and Boards |
| `max_concurrent_subagents` | `4` | Integer from 1 through 64 | Subagents one Bot may run at once |
| `max_subagent_depth` | `1` | Only `1` | How deep Subagents may nest; Subagents do not nest |
| `max_subagent_deliveries` | `8` | Integer from 1 through 64 | Finished Subagent wakes delivered to the parent without a new User Message |
| `subagent_wall_clock` | `"24h"` | Duration from 1 minute through 30 days | Wall-clock limit for a Subagent Run |
| `subagent_max_actions` | `1000` | Integer from 1 through 100,000 | Action limit for a Subagent Run |
| `max_space_file_bytes` | unlimited | `0` or an integer of at least 33,554,432 bytes (32 MiB) | Maximum File bytes one Space may retain; `NEHA_MAX_SPACE_FILE_BYTES` overrides it |
| `automations_per_bot` | `50` | Integer from 1 through 1,000 | Active Automations per Bot |
| `automations_concurrent` | `3` | Integer from 1 through 100 | Concurrent Automation Runs per Space |
| `automations_per_hour` | `60` | Integer from 1 through 100,000 | Automation Firings per Space per hour |
| `automation_wall_clock` | `"1h"` | Duration from 1 minute through 30 days | Wall-clock limit for an Automation Run |
| `automation_max_actions` | `200` | Integer from 1 through 100,000 | Action limit for an Automation Run |
| `automation_auto_pause_failures` | `5` | Integer from 1 through 1,000 | Consecutive failed Automation Runs that pause it |
| `max_thread_handoffs` | `8` | Integer from 1 through 32 | Consecutive automatic Handoffs after the latest human Message in a Thread |
| `unattended_expiry` | `"30m"` | Duration from 1 minute through 30 days | Approval, Question, and Credential request expiry in an Unattended Run |

Durations are strings such as `90m`, `1h30m`, or `2 days`. Each duration must total from 1 minute through 30 days.

A Subagent Run derived from an Automation (Schedule, Watcher, or Webhook) is additionally capped by `automation_wall_clock` and `automation_max_actions` (default `1h` and `200`).

An unknown key or invalid value refuses startup. The error names the key and, when the key is known, the allowed value or range. Restart the Space after changing the file.

Three concurrency limits use two-layer governance:

- `max_concurrent_runs_per_bot`, `max_concurrent_subagents`, and `automations_concurrent` are hot-adjustable by a Space Owner or Admin in **Settings → Preferences** or with `neha space limits set`. The Space keeps those overrides in its record, so changes apply without a restart and are never written back to `config.toml`.
- An Operator may cap all three with the optional environment variables `NEHA_CEILING_CONCURRENT_RUNS_PER_BOT` (1–64), `NEHA_CEILING_CONCURRENT_SUBAGENTS` (1–64), and `NEHA_CEILING_AUTOMATIONS_CONCURRENT` (1–100). When unset or blank, each limit uses its hard maximum of 64, 64, and 100; the deployment templates recommend 12 / 12 / 10 for multi-tenant deployments. A ceiling clamps both the value a Space may set and the value in force at runtime.
- For each of the three limits, the effective value is the Space override when set, otherwise the `config.toml` baseline (or built-in default), capped by the Operator ceiling when set. A `config.toml` baseline above a ceiling does not refuse startup; the Space logs a warning and clamps it at runtime.
- The other 14 `[limits]` keys remain Operator settings in this file and require a Space restart to change. `max_space_file_bytes` can also be set with `NEHA_MAX_SPACE_FILE_BYTES`.

The Admin-wide Automation pause is on the Automations page or with `neha space settings set --pause-automations true`.

### Auto review

Auto review needs no `[approvals]` entry. A Space Admin or Owner chooses the Space's review Model in Settings → Approvals → General or with `neha space review-model set <model-id>` (and `neha space review-model clear` to return to the automatic order). A Space Operator can name a fallback review Model in the same `config.toml`:

```toml
[approvals]
review_model = "gpt-5-mini"
review_timeout = "20s"
```

| Key | Default | Allowed value | What it controls |
| --- | --- | --- | --- |
| `review_model` | none | 1 through 256 printable bytes | Model identifier, or a Provider's Model name, that Auto review uses as its config fallback |
| `review_timeout` | `"20s"` | Duration from 1 through 60 seconds | How long one review call may take before the card asks |

The Model must belong to a Space Provider. A Personal Model is never this fallback. Auto review resolves its Model in this order: the Space's review Model, `review_model`, the Space or deployment default Model, and the acting User's own Personal Model for that User's own Runs. A paused or disabled Provider or Model, a Model that cannot call tools, and another User's Personal Model are skipped at every step. An absent or unusable `review_model` does not refuse the start; the later choices still apply, and Auto review behaves as Standard only when no review Model resolves. [Approvals](approvals.md#auto-review) owns the behavior.

## Limits

- The listener stays on loopback. Do not expose port 7337.
- The Space has no built-in TLS listener; a proxy always terminates TLS.
- Every proxy must be named in `NEHA_TRUSTED_PROXIES`, including one that connects over loopback. Otherwise every client is counted as that proxy's address for sign-in limits.
- The proxy must preserve the public `Host`, including a non-default port, and pass WebSocket upgrades under the same authority.

## Troubleshooting

| Symptom | Cause |
| --- | --- |
| `403` with `the Host header must name this Space` | The proxy changed `Host`; preserve the original header. |
| `403` with `a browser Origin must name this Space` | The public origin names a different host, or the proxy forwards plain HTTP; use the same host over HTTPS. |
| Sign-in reports too many attempts | The proxy does not set `X-Forwarded-For`, is not named in `NEHA_TRUSTED_PROXIES`, or forwards a chain instead of overwriting it with the client address. |
| The WebSocket disconnects | The proxy does not pass the upgrade headers. |
| The browser offers no install | The page is not HTTPS, or its origin does not match the public origin. |

## Mainland China network and mirrors

Direct connections from mainland China to public package registries and model hosts can time out. Neha does not detect the region or inject mirror variables. There is no `PackageMirror` option, and the Space does not choose a mirror from a locale, time zone, or region setting.

An Operator may set public mirrors for a deployment's install and build commands. A Bot may retry a timed-out download with a public mirror after the User adds the skill recipe below. Neither path overrides a proxy or private source that the User set explicitly.

The desktop and Android app update channels use the official release feeds (GitHub Releases and the official CDN at `dl.neha.bot`), and `agent-desktop` keeps using GitHub Releases. This guide does not change them. [Skills](skills.md) covers how a Bot loads a skill. The desktop managed office runtime has its own `NEHA_UV_MIRROR` setting; see [Managed office runtime](computer.md#managed-office-runtime).

### Set mirrors for a deployment

Set the variable for the tool that timed out. Set it only for the process or command that needs it, and keep any existing proxy or private registry setting.

| Tool | Variable | Public mirror |
| --- | --- | --- |
| pip | `PIP_INDEX_URL` | `https://pypi.tuna.tsinghua.edu.cn/simple` |
| uv | `UV_DEFAULT_INDEX` | `https://pypi.tuna.tsinghua.edu.cn/simple` |
| npm | `NPM_CONFIG_REGISTRY` | `https://registry.npmmirror.com` |
| pnpm | `pnpm_config_registry` | `https://registry.npmmirror.com` |
| Hugging Face | `HF_ENDPOINT` | `https://hf-mirror.com` |
| Playwright | `PLAYWRIGHT_DOWNLOAD_HOST` | `https://npmmirror.com/mirrors/playwright` |

For a host that installs or builds for mainland China, set only the variables that host needs in its shell or service environment:

```bash
export PIP_INDEX_URL=https://pypi.tuna.tsinghua.edu.cn/simple
export UV_DEFAULT_INDEX=https://pypi.tuna.tsinghua.edu.cn/simple
export NPM_CONFIG_REGISTRY=https://registry.npmmirror.com
export pnpm_config_registry=https://registry.npmmirror.com
export HF_ENDPOINT=https://hf-mirror.com
export PLAYWRIGHT_DOWNLOAD_HOST=https://npmmirror.com/mirrors/playwright
```

A Local Computer shell inherits the machine user's environment, including proxy settings. Neha strips its `NEHA_*` daemon variables and sets `NEHA_WORKING_DIR`; [Computers](computer.md) covers that boundary. These public mirrors are third-party services, so verify a URL before you rely on it.

### Skill recipe for a Bot

Save the text below as `mainland-china-mirrors/SKILL.md` and add it to the Space with `neha skill add ./mainland-china-mirrors`, or to one Bot with `--bot`. [Skills](skills.md#add-a-skill) covers both paths. The recipe is a normal skill that an Admin or Bot owner adds; no binary or configuration change installs it.

A Bot uses the skill only after its owner enables it: run `neha bot skill enable <bot-id> <skill-id>`, or switch it on under Plugins → Added. [Skills](skills.md#give-a-skill-to-a-bot) covers the command.

```markdown
---
name: mainland-china-mirrors
description: Retry a timed-out pip, uv, npm, pnpm, Hugging Face, or Playwright download in mainland China through a public mirror without overriding a proxy or private source.
---

Use this skill only when a direct download or install for a tool below times out or fails with a network error.

| Tool | Variable | Public mirror |
| --- | --- | --- |
| pip | `PIP_INDEX_URL` | `https://pypi.tuna.tsinghua.edu.cn/simple` |
| uv | `UV_DEFAULT_INDEX` | `https://pypi.tuna.tsinghua.edu.cn/simple` |
| npm | `NPM_CONFIG_REGISTRY` | `https://registry.npmmirror.com` |
| pnpm | `pnpm_config_registry` | `https://registry.npmmirror.com` |
| Hugging Face | `HF_ENDPOINT` | `https://hf-mirror.com` |
| Playwright | `PLAYWRIGHT_DOWNLOAD_HOST` | `https://npmmirror.com/mirrors/playwright` |

1. Check the tool's environment and config for an explicit proxy (`HTTP_PROXY` or `http_proxy`, `HTTPS_PROXY` or `https_proxy`, `NO_PROXY` or `no_proxy`) or a private index or registry. If the User set one, do not replace it; report the timeout and that source.
2. Temporarily set the matching variable for the failed command only, then retry that command once.
3. Do not edit shell profiles, tool configs, lockfiles, or project files, and do not keep the mirror set after the command.
4. Use a mirror that the User names before this table. Use no mirror for a direct connection that succeeded, for general web requests, or for app updates.
5. Do not disable TLS verification or use a URL outside this table and the User's choice.
6. Report the final source used and whether the retry succeeded. If the retry fails, report both the direct and retry errors.
```
