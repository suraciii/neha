# Install Neha

Neha is a self-hosted Deployment: a Control Plane and one or more Spaces that you run on a machine you control. This guide compares the ways to install a published build and points each path at its full walkthrough. It ends with the privacy statement and the complete list of preview limitations.

The first public preview is a Beta. Read the release notes for the version you install, and back up before every update; [Upgrade a Space](upgrading.md) covers the backup, the data policy, and the rollback.

## Choose a path

| Path | Use it for | Status |
| --- | --- | --- |
| [Docker Compose](#docker-compose) | A Linux server, with Caddy in front and one Worker per Hosted Computer | Supported |
| [Linux archive](#linux-archive) | A Linux server without Docker, or a first look with a single binary | Supported |
| [Android APK](#android-apk) | A phone or tablet that connects to a Space you run or join | Supported |
| [Windows installer](#windows-installer-experimental) | A Windows desktop that hosts a Local Space and a Local Computer | Experimental |
| [From source](#from-source) | Development, an unsupported platform, or a build you must audit | — |

[Platforms](../README.md#platforms) states what each status means. A macOS desktop build is also Experimental; [Building and verification](building.md#package-the-desktop-app-for-macos) covers it, and the preview Releases do not ship it as a Supported path.

## Release channels

The [GitHub Releases page](https://github.com/suraciii/neha/releases) publishes both channels:

- **Stable**: `YYYY.M.N`, such as `2026.12.0`.
- **Beta**: `YYYY.M.N-beta.K`, such as `2026.12.0-beta.1`.

A Beta build of the desktop or Android shell receives Beta updates until you turn its beta setting off. Turning it off stops offering Beta updates; it never downgrades the installed version. A Stable release in the same cycle is newer than its Beta releases, so installing that Stable is the safe return. [Upgrade a Space](upgrading.md#return-to-the-stable-track) covers the switch and the backup.

The first preview has no Stable release. Until one is published, set `NEHA_IMAGE_TAG=beta` explicitly, or pin the exact Beta version, and download the Beta APK from the preview's release page. `:latest` exists only after the first Stable release.

## Docker Compose

Use this path on a Linux server with Docker Engine and Compose v2, a public DNS name, and ports 80 and 443 free. The base `compose.yml` pulls the published `ghcr.io/suraciii/neha-*` images; `compose.dev.yml` builds the same stack from source when you prefer that.

1. Get the release's `deploy/` directory: download the source archive from the release page, or clone the repository and check out the release tag.
2. Copy `deploy/.env.example` to `deploy/.env`, then set `NEHA_DOMAIN`, `NEHA_SUPERVISOR_TOKEN`, and `NEHA_HOST_DATA_DIR`. `NEHA_HOST_DATA_DIR` must be the absolute path of this `deploy/data` directory on the Docker host, for example `$(pwd)/data` while you are in `deploy/`; a different path (such as `/srv/neha/data` on a checkout under `/srv/neha`) makes Docker create an empty directory and breaks Worker working directory mounts. Set `NEHA_IMAGE_TAG` to `beta` for the preview channel, `latest` for Stable, or one exact release such as `2026.12.0` or `2026.12.0-beta.1`. The first preview has no `:latest`, so keep `beta` or the exact version until a Stable release exists. `NEHA_IMAGE_REGISTRY` defaults to `ghcr.io/suraciii`; change it only for a mirror.
3. Pull the images and start the stack from `deploy/`:

   ```bash
   docker compose pull
   docker compose up -d
   docker compose logs space
   ```

4. Open the one-time `Setup:` link the Space logs, and create the Space Owner. The first User becomes the Space Owner and Operator while setup creates the default Space.
5. Keep the deployment stopped while you back it up. [Run a Space in containers](container.md) covers the full stack: Caddy, TLS, the Supervisor, Worker egress, data and backups, and upgrades.

The Compose stack runs a Supervisor as root because it manages the Docker socket and the working directory trees. Keep port 8787 private; [SECURITY.md](../SECURITY.md#harden-a-deployment-on-the-internet) covers the exposure checklist.

The release publishes five images: `neha-space`, `neha-supervisor`, `neha-worker`, `neha-supervisor-k8s` for the Kubernetes Supervisor, and `neha-relay` for the self-hosted relay ([Run a Neha Relay](relay.md)). This Compose stack runs the first two as services; the Supervisor pulls `neha-worker` in the background on demand when a Hosted Computer first wakes, so `docker compose pull` does not fetch it. The Compose stack sets `NEHA_WORKER_PULL_MISSING=true` for that pull. On an upgrade, run from `deploy/` to pull the Worker image explicitly as well: `(set -a && . ./.env && set +a && docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-beta}")`. Each release tags its own version. A Stable release moves `:latest` when it is the newest Stable. The release that is newest overall, Beta or Stable, also moves `:beta`; a Beta never moves `:latest`, and a rebuilt older release does not move a channel tag back. Pin `:<version>` when a deployment must not change until an Operator upgrades it.

For a source-built stack, build the images with local tags and use the dev override:

```bash
REGISTRY= TAG=dev PLATFORMS="linux/$(uname -m)" \
  docker buildx bake -f deploy/docker-bake.hcl --load
cd deploy
docker compose -f compose.yml -f compose.dev.yml up -d
```

`PLATFORMS="linux/$(uname -m)"` and `--load` produce an image for this machine that the local Docker daemon can run; the bake file's default of both architectures is for the release workflow, which builds each on a native runner.

## Linux archive

The release publishes Linux archives for both `x86_64` and `aarch64` (`arm64`): `neha-v<version>-linux-x86_64.tar.gz` and `neha-v<version>-linux-aarch64.tar.gz`, each with a `.sha256` checksum and build provenance attestation. This path runs one `neha` process on a host (with Hosted Computers in the Space process) or installs the `neha` CLI to pair a remote Linux server as a Local Computer.

1. Download the archive matching your CPU architecture (`uname -m`) and its `.sha256` file from the release. Verify the checksum before you extract the archive:

   ```bash
   sha256sum -c neha-v2026.12.0-beta.1-linux-x86_64.tar.gz.sha256
   tar -xzf neha-v2026.12.0-beta.1-linux-x86_64.tar.gz
   ```

2. The archive extracts to `neha-<version>-linux-<arch>/` and holds the release binary and the built browser client under `./ui`. Enter that directory and start the Space with a data directory you choose:

   ```bash
   cd neha-<version>-linux-x86_64
   NEHA_HOME=/srv/neha ./neha serve
   ```

   `./neha serve` finds the sibling `./ui` directory automatically; pass `--ui ./ui` if you prefer to name it explicitly.

   Open the one-time `Setup:` line the process prints.

3. Put the process under a service manager and keep its listener on loopback. [Serve a Space on a domain](deploying.md) gives a systemd unit, a Caddy or nginx proxy, and the notification setup.
4. Stop the deployment before a backup. [Upgrade a Space](upgrading.md) covers `neha deployment backup`, `verify`, and `restore`.

A Local Computer on the same Linux machine pairs through the local ticket and then runs commands natively as your own user. `bubblewrap` is needed only for a process-local Hosted Computer. [Computers](computer.md#pair-the-machine) covers pairing and [Building and verification](building.md#a-computer-sandbox) lists the package names.

## Android APK

The Android app is the browser client in an app shell. It connects to a Space you already run or join and keeps no copy of the record.

1. Download the signed APK from the release: `Neha-<version>-release.apk`. The app is not on Google Play. The release also publishes `android-latest.json`, the manifest the in-app updater reads.
2. Open the APK and allow installs from that source when Android asks. The first unknown-source prompt is expected.
3. Enter the Space's public `https://` address or an invitation link. For a Space on your own machine, a loopback `http://` address works while developing.
4. Use the in-app update banner to install a newer release. It downloads into the app's private cache, verifies the size and SHA-256 digest, and lets Android show its own install confirmation. Saved Spaces and the sign-in stay in place.

The release version maps to Android's `versionCode` as `(YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P`, where `P` is `1` through `98` for `beta.1` through `beta.98` and `99` for Stable. For example, `2026.12.0-beta.1` is `261_200_001` and `2026.12.0` is `261_200_099`. One package, `ai.neha.android`, and one release key let a Beta install over an earlier Beta and the Stable release install over its Betas without uninstalling.

The Spaces screen has a **Receive Beta previews** switch: a Beta build starts with it on and a Stable build starts with it off. While it is on, the shell reads the Releases feed and offers the greatest published version, Beta or Stable. While it is off, it reads only the Stable `latest` manifest; before the first Stable release, that read returns 404, which the shell treats as no update. Turning the switch off never downgrades the app.

The Android shell has no native push notifications, because the system WebView has no Web Push. For notifications, install the browser client from the Space's public HTTPS origin instead. [Use Neha on Android](android.md) covers the shell, and [Notifications](notifications.md) covers the browser install and the per-device opt-in.

## Windows installer (Experimental)

The Windows build packages the desktop shell, a Space sidecar, and the Local Computer. It is Experimental for this preview.

1. Download `Neha-Setup-<version>.exe` from the release. The release also publishes its `.blockmap` and `latest.yml` for the desktop updater; you need only the `.exe` to install by hand.
2. Run it. The installer is not code-signed, so Windows SmartScreen warns: choose **More info**, then **Run anyway**.
3. On the welcome screen (**Neha is here**), choose how to start.
   - Choose **Start on this computer** to open a Local Space. Neha creates the Space Owner automatically with your OS username and signs you in, so there is no setup form; add a password later under **Settings → Devices & security → Password & sign-in** if you want to sign in from another browser. Opening it always starts this machine's Local Computer. A new Local Computer starts at Ask once, so a Bot's first action on it asks in Chat before it runs commands and file tools natively; **Only {Bot}** allows that Bot, or **Allow all Bots on {Computer}** sets the machine to Run directly. Its working directory defaults to `%USERPROFILE%\.neha\local`; change the working directory and the policy on the Computer's page in **Settings → Personal Computers**.
   - To join an existing Space, choose **Connect to Neha remotely**. Paste the invitation link or Space address and choose **Connect**.
4. The Local Computer runs with Neha and has no Stop action; quit Neha to take this computer offline. Any other Space you add this computer to stays online automatically while Neha runs; the **Local Computer** menu and tray show read-only status, and closing the window to the tray shows a one-time notice. Choose **Open Local Space in Browser** there to sign the system browser in with a one-use handoff. It runs as your Windows user after that consent, under its [execution policy](computer.md#the-execution-policy). [SECURITY.md](../SECURITY.md#security-boundaries) covers the boundary.

The macOS desktop build is packaged from source with [Building and verification](building.md#package-the-desktop-app-for-macos). It is Experimental too, and the release publishes no macOS asset.

## From source

Check that the required build tools are present, build and install `neha` plus the browser client into `~/.local`, and start a Space from any directory:

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

Without `just`, run `python3 scripts/install.py` directly. `just install` uses the `release-fast` Cargo profile, installs `~/.local/bin/neha` and `~/.local/share/neha/ui`, and checks whether `~/.local/bin` is on `PATH`. `neha serve` discovers the installed browser client automatically. Keep `NEHA_HOME` separate from `~/.local/share/neha` so the data directory does not contain `~/.local/share/neha/ui`.

Pass a custom prefix or profile when needed, upgrade in place after pulling, or uninstall without touching `NEHA_HOME`:

```bash
just install "$HOME/opt/neha" release
git pull && just install
just uninstall
```

[Building and verification](building.md) lists the toolchain, the Hosted Computer sandbox package, the PostgreSQL and Android requirements, and the verification gates. [Quick start: chat with a Bot](quickstart.md) takes this path from setup through the first reply.

## Upgrade

Stop the deployment, back it up, install the next build, and start it again. A Compose upgrade pulls the new Space and Supervisor images; from `deploy/`, also pull the matching Worker image explicitly with `(set -a && . ./.env && set +a && docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-beta}")`, because the Supervisor fetches a Worker image only when one is missing and an existing Worker container keeps its old image. Do not install an older build over a record a newer build wrote. [Upgrade a Space](upgrading.md) is the single guide for the backup commands, the version and data policy, the rollback, and the return to Stable.

## Privacy

Neha collects no telemetry, no usage statistics, and no crash reports. OpenTelemetry feeds a local metrics registry only; the process exports nothing. Diagnostics are JSON lines on stderr, and the optional `GET /metrics` endpoint is closed by default and serves only the process that enables it.

The Space opens a network connection only for a feature you configure or opt into:

- **Providers** are called when a Bot runs with one. Remove a Provider to stop its calls.
- **MCP servers** are called when a Bot uses one of their tools. Disable or remove the server to stop its calls.
- **S3 or another object store** is called when Files are stored there. Leave the store unset to keep File bytes local.
- **Mail** is sent through `NEHA_MAIL_URL` (an HTTP JSON gateway) or `NEHA_SMTP_URL` (a standard SMTP relay, egress TCP 465 or 587) when email verification, an Account invitation, password reset, or Email OTP needs a message. Without either, the Deployment stays in self-test mode and sends no mail.
- **Your external identity providers** are contacted only when a User signs in through one. The browser goes to the provider's authorization endpoint, and the Control Plane reads the provider's discovery document, token endpoint, and signing keys. A Deployment that configures no provider in `[auth]` makes no such call.
- **The `models.dev` catalog** is refreshed in the background every `refresh_hours`, 24 by default. Set `refresh_hours = 0` in `<NEHA_HOME>/spaces/<space-id>/config.toml` to turn the background refresh off; `neha catalog refresh` still fetches the catalog when you run it.
- **GitHub Releases** is checked by a released desktop or Android shell for a new version. Development and nightly builds do not check. The check sends no Account or Chat data.
- **The `agent-desktop` driver** is downloaded from `vercel-labs/agent-desktop` when you enable or pair a Local Computer, including pairing this machine to a remote Hosted Space, and its SHA-256 is verified. Pairing, shell, and file access work while it downloads.
- **Web Push** reaches your browser vendor's push service only after you enable notifications on a device. The Space encrypts each payload for that browser; the push service sees the endpoint, timing, and size, not the Bot's name or the Chat.
- **External Plugin sources** are contacted only when an Admin installs or updates an external Plugin from a source the Space allows. No external source is allowed by default.
- **A Bot's own commands** reach whatever its Computer's network allows. A Worker follows its egress mode (`auto` by default in the Compose stack), and a Local Computer uses the machine's network.

The served browser client loads no third-party scripts or fonts, and it sends no analytics. [SECURITY.md](../SECURITY.md) states the boundaries and how to report a vulnerability.

## Known limitations

- The preview is a Beta. An update can migrate data forward but never backward; some preview updates may require a data reset, and no downgrade is supported.
- A Worker-backed Hosted Computer is a container, not a virtual machine, and Bots on one Computer share its working directory and can reach each other's files.
- The browser client does not stream a reply. It shows a working state and the Run's activity as it happens.
- A Page created in a Group starts with Group access. The viewer and `neha page share` offer Private, People, and Space only, so the owner cannot choose or restore Group access from the client.
- A member who leaves a Group does not cause its Tasks or Threads to be reassigned.
- Search answers one bounded page: the newest 20 matches per kind, and up to 100 after a widening. It offers no further page.
- The clipboard is not synchronized. **Paste** or Ctrl/Cmd+Shift+V sends text from your clipboard to a Screen only when you trigger it, and nothing returns from the Screen to your clipboard.
- A Vault entry reaches a Bot's shell and skill scripts on a Local Computer and a Hosted Computer. The file tools receive no Vault value.
- A process-local Hosted Computer cannot be started, stopped, or deleted on demand; that lifecycle belongs to a Worker-backed Computer.
- The Android shell has no native push notifications.
- A single-Space Deployment cannot delete its default Space. A multi-Space Deployment can delete an owned Space from Your Spaces.
- A Standalone Deployment's master key and database sit on the same machine, so a host compromise exposes both.
- The Windows and macOS desktop builds and their Local Computers are Experimental.
