<div align="center">

<img src="ui/public/icons/icon-512.png" alt="Neha" width="72" />

# Neha

**Neha is here.**

[![Release](https://img.shields.io/github/v/release/suraciii/neha?include_prereleases&style=flat&label=Release&labelColor=525252&color=1f1f1f)](https://github.com/suraciii/neha/releases)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-1f1f1f?style=flat&labelColor=525252)](LICENSE)
[![Clients](https://img.shields.io/badge/Clients-Web%20%C2%B7%20Desktop%20%C2%B7%20Android%20%C2%B7%20CLI-1f1f1f?style=flat&labelColor=525252)](#platforms)

[简体中文](README.md) · **English**

Neha is an open-source, self-hosted AI assistant that runs on your own computer or server with your own models. It uses real computers, everyday software, and coding agents to get things done for you.

[Get started](#get-started) · [Examples](#examples) · [How it works](#how-it-works) · [Privacy & security](#privacy-and-security) · [Documentation](docs/README.md) · [Vision](specs/VISION.md)

</div>

![Neha on mobile showing an interactive shopping comparison Card and a one-tap email reply Card](docs/assets/mobile-cards.webp)

## Examples

### Cards and Pages

When comparing options or compiling research, a Bot posts a structured inline Card with tabs and actions right in Chat, and opens a full versioned [Page](docs/pages.md) side by side when you want deeper detail.

![Neha desktop view with an inline headphone comparison Card alongside an interactive Amazon Headphone Picks Page](docs/assets/hero-desktop.webp)

### Groups with humans and Bots

Bring teammates and specialized Bots into a shared [Group](docs/groups.md). Mention a Bot to research or draft in a focused Thread while everyone keeps the full context.

![Product Group conversation with a structured User Interviews Card inside the open Thread](docs/assets/team-group.webp)

### Boards

When work branches into parallel tracks, organize it on a four-lane [Board](docs/boards.md). Bots pick up ready Tasks automatically and pause in **Needs attention** whenever a decision waits on you.

![Q2 Plan four-lane Board highlighting a Waiting on you decision Task](docs/assets/product-board.webp)

## Key capabilities

- **Cards and Pages**: Alongside text replies, Bots output structured inline Cards (metrics, tabs, progress, and quick actions) and versioned [Pages](docs/pages.md) that can be saved and shared on mobile and desktop, with support for [voice](docs/voice.md) and Office documents.
- **Real computers and live screen control**: Bots run commands, files, browsers, desktop apps, and coding agents (such as Claude Code, Codex, or `pi`) inside isolated Hosted Computers, on your own Local Computer, or over SSH. You can [watch a Bot's screen live and take control](docs/screen.md) whenever needed.
- **Memory, Automations, and Approvals**: Bots keep Memory across conversations, run scheduled Automations and command watchers in the background, and pause for your [Approval](docs/approvals.md), Question, or Credential request when an action crosses a boundary (such as sending [email](docs/email.md)).
- **Vault isolation**: Store logins, API keys, and personal details in the Space [Vault](docs/vault.md). Secrets are injected only into approved tool executions and scrubbed before any output reaches the model.
- **Solo and team**: Start in a one-to-one Chat with your Primary Bot; expand to shared [Groups](docs/groups.md), [Boards](docs/boards.md), Tasks, and shared Bots whenever work involves teammates or parallel tracks, or share stripped `.neha-bot` [Bot templates](docs/bot-templates.md) offline or via public links.
- **Models and extensions**: Connect major model providers, custom OpenAI-compatible or Anthropic endpoints, and local models. Extend Bots with MCP servers, Skills, and Plugins.
- **Clients and remote access**: Access your Space from Web, Desktop, [Android](docs/android.md), the full-parity `neha` CLI, or [Telegram and other Chat channels](docs/channels.md), over local or Tailscale encrypted Direct Access, a self-hosted Relay, Tailscale Serve, or your own HTTPS reverse proxy. The interface supports Simplified Chinese and English out of the box.

## Get started

To try Neha on your own machine, download the desktop app (currently experimental) or the Linux single binary. For an always-on Space reachable from your phone anywhere, deploy with Docker Compose. Published builds are available on [GitHub Releases](https://github.com/suraciii/neha/releases).

### Explore with an AI agent

Paste this prompt into your AI agent:

> Read `https://raw.githubusercontent.com/suraciii/neha/main/llms.txt` and introduce Neha to me.

### Desktop and Android

- **macOS** (Apple Silicon, experimental): download `Neha-<version>-mac-arm64.dmg` and choose **Start on this computer** for a Local Space, or **Connect to Neha remotely** to join an existing Space. See [Use Neha Desktop](docs/desktop.md).
- **Windows** (experimental): download `Neha-Setup-<version>.exe` to run a Local Space or join an existing Space. See [Use Neha Desktop](docs/desktop.md).
- **Android**: install `Neha-<version>-release.apk` and connect by scanning your Space's QR code. See [Use Neha on Android](docs/android.md).

### Linux single binary

```bash
VERSION=2026.12.0
tar -xzf "neha-v${VERSION}-linux-x86_64.tar.gz"
cd "neha-${VERSION}-linux-x86_64"
NEHA_HOME="$HOME/.local/state/neha" ./neha serve
```

On ARM64 hosts, download `neha-v<version>-linux-aarch64.tar.gz` instead. Open the one-time `Setup:` link printed on startup to create your account and connect a model provider.

### Self-hosted server (Docker Compose)

Run an always-on Space with HTTPS (Caddy), PostgreSQL, and isolated Hosted Computers:

```bash
git clone https://github.com/suraciii/neha.git
cd neha/deploy
cp .env.example .env
# Set NEHA_DOMAIN, NEHA_HOST_DATA_DIR, NEHA_SUPERVISOR_TOKEN, and NEHA_POSTGRES_PASSWORD
docker compose pull && docker compose up -d
docker compose exec space neha deployment doctor --json
docker compose exec space neha deployment setup-url
```

Open the one-time Setup URL to create your Owner account and connect a model provider. If another reverse proxy or load balancer already owns ports 80 and 443, layer `deploy/compose.external-proxy.yml` instead of editing `compose.yml`. See [Install Neha](docs/install.md) for full instructions, release channels, and [Kubernetes deployment](docs/cluster.md).

### Verify downloads

Every release archive, installer, and APK ships with a GitHub build provenance attestation (and `.sha256` checksums for Linux archives):

```bash
VERSION=2026.12.0
sha256sum -c "neha-v${VERSION}-linux-x86_64.tar.gz.sha256"
gh attestation verify "neha-v${VERSION}-linux-x86_64.tar.gz" --repo suraciii/neha
```

## How it works

```mermaid
flowchart LR
  subgraph Clients["Clients"]
    Web["Web / Desktop / Android"]
    CLI["neha CLI"]
    IM["Telegram / Channels"]
  end

  subgraph Space["Neha Space (Local or Self-Hosted)"]
    Core["Chats · Groups · Boards · Automations"]
    Safety["Approvals · Memory · Vault · Pages"]
  end

  subgraph Execution["Computers & Models"]
    Hosted["Hosted Computer (Container / Sandbox)"]
    Local["Local Computer (Your Machine)"]
    SSH["SSH Computer"]
    Models["Model Providers · MCP · Skills"]
  end

  Web --> Space
  CLI --> Space
  IM --> Space
  Space --> Hosted
  Space --> Local
  Space --> SSH
  Space --> Models
```

## Platforms

| Platform | Distribution | Status | Best for |
| --- | --- | --- | --- |
| Linux (`x86_64`, `aarch64`) | Docker images, `.tar.gz` archive, Kubernetes | Supported | Always-on servers, Local Spaces, CLI, and headless Local Computers |
| Web (PWA) | Served directly by every Space | Supported | Desktop and mobile browsers, Web Push notifications |
| CLI (`neha`) | Bundled in Linux archives and source builds | Supported | Scripting, terminal workflows, and remote machine pairing |
| Android | Signed `.apk` with in-app updater | Supported | Connecting to Local or Hosted Spaces with UnifiedPush alerts |
| macOS (`arm64`) | `.dmg` / `.zip` desktop app | Experimental | Local Space, desktop client, and Local Computer |
| Windows (`x64`) | `.exe` desktop installer | Experimental | Local Space, desktop client, and Local Computer |

Supported platforms are primary release targets; Experimental platforms ship in releases and build in CI, but may have platform-specific caveats noted in [Install Neha](docs/install.md).

## Privacy and security

Neha collects no telemetry, no usage analytics, and no crash reports. It opens outbound network connections only for features you explicitly configure or enable. See [Privacy](docs/install.md#privacy) for every outbound connection and how to disable it.

Neha's security boundaries are explicit: Hosted Computers run in containers or sandboxes rather than VMs, Bots sharing one Computer share its working directory, a Local Computer runs as your OS user after explicit consent, and the Vault keeps secrets out of model context rather than defending against a compromised host. See [SECURITY.md](SECURITY.md) for the full threat model, internet hardening checklist, and private vulnerability reporting.

## Documentation

- [Install Neha](docs/install.md) — Compare deployment paths, release channels, download verification, privacy, and known limitations.
- [Quick start](docs/quickstart.md) — Start a Space, connect a model provider, and work with your first Bot in minutes.
- [Use Neha Desktop](docs/desktop.md) — Run a Local Space, switch Spaces, and configure remote access on macOS and Windows.
- [Use Neha on Android](docs/android.md) — Install the APK, pair by QR or Direct Access, and set up UnifiedPush notifications.
- [All guides](docs/README.md) — Complete user, integration, and operator documentation.
- [Specs](specs/) and [domain language](CONTEXT.md) — Product vision, contracts, and shared terms.

## Community and support

- **Questions & ideas**: open a [Feature request](https://github.com/suraciii/neha/issues/new?template=feature_request.yml) or browse [GitHub Issues](https://github.com/suraciii/neha/issues).
- **Bug reports**: file a [Bug report](https://github.com/suraciii/neha/issues/new?template=bug_report.yml) (include `neha diagnostics` output when reporting server issues; it strips private content).
- **Security vulnerabilities**: report privately through [GitHub Security Advisories](https://github.com/suraciii/neha/security/advisories/new).
- **Release history**: see [CHANGELOG.md](CHANGELOG.md) and [GitHub Releases](https://github.com/suraciii/neha/releases).
- **Code of conduct**: read [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

## Development

Repository layout:

- `crates/` — Rust workspace (server, Bot runtime, Computer daemon, CLI, Relay, P2P bridge)
- `ui/` — Web client (SolidJS, TypeScript) served directly by the Space
- `apps/` — Desktop (Electron) and Android shells
- `deploy/` — Docker Compose and Kubernetes manifests

Build and install from source:

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

Run `just ci` for the full verification suite. See [Building and verification](docs/building.md) and [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

## License

Neha is licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
