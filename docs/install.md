# Install Neha

[English](install.md) | [简体中文](zh-CN/install.md)

Neha runs locally on your own computer or self-hosted on a server you control. This guide compares the installation paths, explains release channels and download verification, and states Neha's privacy posture and known limitations.

Back up your data before every upgrade; [Upgrade a Space](upgrading.md) covers backup, verification, and rollback.

## Choose a path

| Path | Best for | Status |
| --- | --- | --- |
| [Docker Compose](#docker-compose) | A Linux server (or Apple Silicon Mac) with automatic HTTPS, PostgreSQL, and isolated Hosted Computers | Supported |
| [Linux archive](#linux-archive) | A Linux server without Docker, a single-binary local run, or installing the `neha` CLI | Supported |
| [Android APK](#android-apk) | A phone or tablet connecting to a Local or Hosted Space | Supported |
| [macOS installer](#macos-installer-experimental) | A Mac running a Local Space, desktop client, and Local Computer | Experimental |
| [Windows installer](#windows-installer-experimental) | A Windows PC running a Local Space, desktop client, and Local Computer | Experimental |
| [From source](#from-source) | Development, custom builds, or auditing from source | — |

For multi-node Kubernetes deployments, see [Operate a Neha Cluster](cluster.md).

## Release channels

The browser client also offers the installers: open **Get the app** in a Space's account menu, or **Add to Home Screen** on an iPhone, to install the desktop app, the Android app, or the web app itself. A self-hosted Deployment can serve its own copies; [Serve a Space on a domain](deploying.md#client-app-downloads) covers those settings.

[GitHub Releases](https://github.com/suraciii/neha/releases) is the immutable source for Release builds (`YYYY.M.N`, such as `2026.12.3`). Official clients read Release updates from the official CDN at `https://dl.neha.bot/releases`, and container images use immutable Release tags and the rolling `:latest` tag.

Beta previews (`YYYY.M.N-beta.K`) are published as GitHub prereleases and container images under `:beta`. Existing Beta desktop and Android packages keep following the Beta track; the apps have no Beta switch, so new installs should use Release or Nightly. [Upgrade a Space](upgrading.md#leave-beta-or-nightly) covers leaving Beta.

Nightly builds from `main` use desktop version `0.0.<N>-ci.g<sha7>` and publish `linux/amd64` container images under `:nightly` and immutable `:nightly-YYYYMMDD-g<sha7>` tags. Nightly desktop builds update from the official Nightly feed at `https://dl.neha.bot/nightly/`; unsigned macOS builds do not update automatically. The Nightly feed has no directory listing: read `latest.yml` (Windows) or `latest-mac.yml` (macOS) at `https://dl.neha.bot/nightly/`, and download the installer named by `path` or `files[].url` under the same URL. Unsigned or unnotarized macOS Nightly builds publish no `latest-mac.yml`; download the DMG from the latest successful **Nightly** workflow run in Actions instead. Linux `x86_64` archives and Android APKs remain GitHub Actions artifacts for 5 days.

Nightly builds test unreleased changes from `main` and stay on the Nightly track. To return to Release, install a compatible Release build or restore a backup.

## Verify downloads

Every release archive, desktop installer, and Android APK ships with a GitHub build provenance attestation. Linux archives also include a `.sha256` checksum file.

Verify a download before installing:

```bash
sha256sum -c neha-v<version>-linux-x86_64.tar.gz.sha256
gh attestation verify neha-v<version>-linux-x86_64.tar.gz --repo suraciii/neha
```

Use `gh attestation verify <file> --repo suraciii/neha` for macOS `.dmg`/`.zip`, Windows `.exe`, and Android `.apk` assets as well.

## Docker Compose

Use Docker Compose on a Linux server with Docker Engine, Compose v2, a public DNS name, and ports 80 and 443 open. The base `compose.yml` pulls published multi-architecture images (`linux/amd64` and `linux/arm64`) from `ghcr.io/suraciii`.

1. Download the source archive from [GitHub Releases](https://github.com/suraciii/neha/releases) or clone the repository and check out the release tag.
2. From `deploy/`, copy `.env.example` to `.env` and configure the required settings:
   - `NEHA_DOMAIN` — your public domain name.
   - `NEHA_HOST_DATA_DIR` — the absolute path to `deploy/data` on the Docker host (for example `$(pwd)/data` from inside `deploy/`).
   - `NEHA_SUPERVISOR_TOKEN` — a long random shared secret for the Space-to-Supervisor API.
   - `NEHA_POSTGRES_PASSWORD` — a long URL-safe random password for the bundled PostgreSQL service.
   - `NEHA_IMAGE_TAG` — `latest` for Release, `beta` for Beta previews, `nightly` for Nightly (`linux/amd64` only), or an exact version such as `2026.12.3`.
3. Pull the images, start the stack, and verify it from `deploy/`:

   ```bash
   docker compose pull
   docker compose up -d
   docker compose exec space neha deployment doctor --json
   docker compose exec space neha deployment setup-url
   ```

   If another reverse proxy or load balancer already owns ports 80 and 443 on
   the host, layer `-f compose.yml -f compose.external-proxy.yml` instead of
   editing `compose.yml`. See [Behind an existing reverse proxy or load balancer](container.md#behind-an-existing-reverse-proxy-or-load-balancer).

4. Open the one-time Setup URL returned by `neha deployment setup-url` to
   create the Space Owner account and connect a model provider. Before initial
   setup finishes, `doctor` reports `phase: "awaiting_setup"` (`healthy: true`)
   and Space `/api/*` routes return `503` with `{"error": "setup_required"}`.
   After setup completes, run `neha deployment doctor --json --public-url
   https://<your-domain>` to confirm `phase: "ready"`.

See [Run a Space in containers](container.md) for TLS details, macOS and external-proxy Compose overrides, Worker egress controls, backups, and upgrades, and [SECURITY.md](../SECURITY.md#harden-a-deployment-on-the-internet) for the internet hardening checklist.

## Linux archive

Releases include prebuilt Linux archives for `x86_64` and `aarch64` (`arm64`): `neha-v<version>-linux-x86_64.tar.gz` and `neha-v<version>-linux-aarch64.tar.gz`. Each archive contains the `neha` binary and its bundled browser client under `./ui`.

1. Download the archive matching `uname -m` and verify it:

   ```bash
   sha256sum -c neha-v<version>-linux-x86_64.tar.gz.sha256
   tar -xzf neha-v<version>-linux-x86_64.tar.gz
   ```

2. Start a Space with a dedicated data directory:

   ```bash
   cd neha-<version>-linux-x86_64
   NEHA_HOME="$HOME/.local/state/neha" ./neha serve
   ```

3. Open the one-time `Setup:` link printed on startup.

For always-on server use behind Caddy or Nginx with systemd, see [Serve a Space on a domain](deploying.md). For sandboxed process-local Hosted Computers on Linux, install `bubblewrap` ([Building and verification](building.md#a-computer-sandbox)).

## Android APK

The Android app connects to any Local or Hosted Space you run or join.

1. Download `Neha-<version>-release.apk` from [GitHub Releases](https://github.com/suraciii/neha/releases) and allow installation from that source when Android prompts.
2. Enter your Space's `https://` address, paste an invitation link, or tap **Scan QR code** to pair with a Local or Hosted Space.
3. Future updates appear in an in-app banner; the app verifies the download's size and SHA-256 digest before Android installs it.

For native push notifications through a deployment's built-in Push Relay or UnifiedPush (such as ntfy or NextPush), Direct Access, and full details, see [Use Neha on Android](android.md).

## macOS installer (Experimental)

The macOS desktop app packages the desktop client, a local Space runtime, and the Local Computer daemon. Requires macOS 13 or later.

1. Download `Neha-<version>-mac-arm64.dmg` (Apple Silicon) from [GitHub Releases](https://github.com/suraciii/neha/releases).
2. Open the `.dmg` and drag **Neha** to **Applications**.
3. On first launch, choose **Start on this computer** to open a Local Space immediately, or **Connect to Neha remotely** to join an existing Space.

See [Use Neha Desktop](desktop.md) for Local Computer consent, background tray behavior, Remote Access, and updates.

## Windows installer (Experimental)

The Windows desktop installer packages the desktop client, a local Space runtime, and the Local Computer daemon.

1. Download `Neha-Setup-<version>.exe` from [GitHub Releases](https://github.com/suraciii/neha/releases).
2. Run the installer. If an unsigned preview build triggers Windows SmartScreen, choose **More info** and **Run anyway** only after confirming the download came from the official Releases page.
3. On first launch, choose **Start on this computer** for a Local Space, or **Connect to Neha remotely** to join an existing Space.

See [Use Neha Desktop](desktop.md) for full desktop guidance.

## Self-hosting and update feeds

Official clients and Spaces use official update feeds by default. Desktop and Android apps check the official release feed, published on GitHub Releases and served through the official CDN at `https://dl.neha.bot/releases`, for Release and Beta updates; Nightly desktop builds check the official Nightly feed at `https://dl.neha.bot/nightly/`; and Spaces pull `ghcr.io/suraciii` images. A self-hosted Deployment does not need to run its own update feed.

- **Space installers.** [Serve a Space on a domain](deploying.md#client-app-downloads) covers `NEHA_CLIENT_DOWNLOADS_DIR`, `NEHA_CLIENT_DOWNLOADS_BASE_URL`, and `NEHA_CLIENT_DOWNLOADS_MODE`. `neha deployment downloads sync` mirrors the current Release by default, can sync Beta with `--channel beta` or an exact `--version`, and does not mirror Nightly.
- **Container registry.** For a private registry, set `NEHA_IMAGE_REGISTRY` and mirror every image the stack uses, including `neha-worker` and any `neha-worker-bin`, `neha-supervisor-k8s`, or `neha-relay` image you run. Keep all images on the same tag.
- **Computer updates.** `NEHA_COMPUTER_RELEASES_DIR` and `NEHA_COMPUTER_UPDATE_UPSTREAM` mirror Release updates for paired Computers. `neha update --trust-space-builds` (or `NEHA_COMPUTER_TRUST_SPACE_BUILDS=1`) trusts a Space's own build; [Serve a Space on a domain](deploying.md#computer-update-sources) covers every source.

To run a Nightly deployment without hosting a feed:

1. Set `NEHA_IMAGE_TAG=nightly` (or pin `nightly-YYYYMMDD-g<sha7>`) in `deploy/.env`; Nightly images support `linux/amd64` only. Back up first, pull `neha-worker:nightly` explicitly, and remove old Workers as [Upgrade](container.md#upgrade) describes.
2. Install Neha Desktop from the official Nightly feed at `https://dl.neha.bot/nightly/` (see [Release channels](#release-channels) for how to find the current installer). The desktop app follows that feed automatically; the self-hosted Space does not serve a Nightly feed.
3. For an independent CLI or Local Computer paired to a Nightly Space, set `NEHA_COMPUTER_ALLOW_TRUSTED_SPACE_BUILD=1` on the Space and opt in on the Computer with `neha update --trust-space-builds`, `NEHA_COMPUTER_TRUST_SPACE_BUILDS=1`, or `trust_space_builds: true` in its `computer.json` entry.

Do not use Nightly in a fully offline intranet that cannot reach the official feeds. Use a Release deployment with `NEHA_CLIENT_DOWNLOADS_DIR`, `NEHA_COMPUTER_RELEASES_DIR`, and a private container registry instead.

## From source

Check that build tools are installed, build `neha` and its browser client, and install into `~/.local`:

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

Without `just`, run `python3 scripts/install.py`. Keep `NEHA_HOME` separate from `~/.local/share/neha`, where `just install` places the web client (`~/.local/share/neha/ui`).

To install to a custom prefix, upgrade after pulling, or uninstall (without touching `NEHA_HOME`):

```bash
just install "$HOME/opt/neha" release
git pull && just install
just uninstall
```

See [Building and verification](building.md) for full toolchain requirements and test suites, and [Quick start](quickstart.md) for your first conversation.

## Upgrade

Stop the deployment, create and verify a backup, install the new version, and start it again. For Docker Compose deployments, pull the matching `neha-worker` image in addition to `docker compose pull` so new Workers use the updated image. See [Upgrade a Space](upgrading.md) for the complete procedure and rollback steps.

## Privacy

Neha collects no telemetry, no usage analytics, and no crash reports. Diagnostics are local JSON logs on stderr, and the optional `GET /metrics` endpoint is closed by default.

It opens outbound connections only for features it needs or you configure: packaged desktop and Android apps check for updates by default, and the model catalog refreshes every 24 hours by default. The list below covers each outbound connection and how to disable it:

- **Model Providers**: called when a Bot runs with a configured Provider. Remove the Provider to stop calls.
- **MCP servers**: called when a Bot uses their tools. Disable or remove the server to stop calls.
- **Object storage (S3)**: called when an S3-compatible store is configured for Files or archived Workspaces. Leave unset to keep Files local.
- **Email delivery**: called through `NEHA_MAIL_URL` or `NEHA_SMTP_URL` when email verification, invitations, password resets, or Email OTP are configured.
- **External identity providers (OIDC)**: contacted only when configured under `[auth]` and used to sign in.
- **Model catalog (`models.dev`)**: refreshed in the background every 24 hours by default. Set `refresh_hours = 0` under `[catalog]` in the Space's `config.toml` to disable automatic refreshes.
- **Update checks**: packaged desktop and Android apps check the official update feeds (GitHub Releases and `dl.neha.bot`) for newer versions without sending Account or Chat data.
- **Local Computer runtimes and automation helpers**: when you enable or pair a Local Computer, Neha downloads the platform app-control helper (`dsh-cua` on macOS and Windows `x64`, or `agent-desktop` on other platforms and as fallback), verified against bundled checksums. Neha Desktop also downloads a managed local Python office runtime (`uv`, Python 3.12, and document/PDF/chart packages) into `~/.neha/runtime/` when preparing local office tools.
- **Self-hosted Relay and P2P Relay**: contacted only when you configure a Relay URL for Remote Access or Direct Access.
- **Push notifications**: reaches your browser vendor's Web Push service (or your chosen UnifiedPush distributor on Android) only after you enable notifications on a device. Payloads are end-to-end encrypted for the device.
- **Chat channels**: connects outbound to WeChat or Telegram only when you bind an account in **Settings → Channels**.
- **External Plugins**: contacted only when an Admin installs or updates a Plugin from an explicitly allowed source.
- **Bot commands**: follow the network access configured for the Bot's Computer (Worker egress rules for Hosted Computers, or your machine's network for Local Computers).

The served web client loads no third-party scripts or external fonts and sends no analytics. See [SECURITY.md](../SECURITY.md) for security boundaries and vulnerability reporting.

## Known limitations

- **No downgrade**: upgrades migrate Space data forward in place; always back up before updating.
- **Containers, not VMs**: worker-backed Hosted Computers provide container isolation rather than virtual-machine isolation. Each Bot works in its own folder, and Bots on the same Computer can read and change each other's files.
- **Non-streaming chat replies**: the chat UI shows live progress, plans, and tool steps while a Bot works, then displays the completed reply.
- **Search window**: Search returns the newest 20 matches per kind. **Load more** in the browser client's Search loads older matches, and `neha search --older` widens each kind to up to 100 matches.
- **Clipboard on remote screens**: clipboard sync is manual—use **Paste** (`Ctrl/Cmd+Shift+V`) to send text to a Bot's Screen; text is not copied back automatically.
- **Vault scope**: Vault credentials are available to shell commands and Skill scripts, not directly to built-in file tools.
- **Process-local Hosted Computers**: on a single-binary Linux install without Docker, Hosted Computers run in-process and do not offer on-demand wake/stop or live screen viewing.
- **Desktop platforms**: macOS and Windows desktop installers are Experimental; experimental installers may be unsigned depending on release signing availability.
