# Neha

[English](README.md) | [简体中文](README.zh-CN.md)

[![CI](https://github.com/suraciii/neha/actions/workflows/ci.yml/badge.svg)](https://github.com/suraciii/neha/actions/workflows/ci.yml)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue.svg)](LICENSE)

*Neha is here.*

An open-source alternative to Grok Bot. Run it local-only on your own computer or self-host it for a team—bring your own LLM providers and computers, continue your work from your phone or Telegram, and share your Bots with others.

[Get started](#get-started) · [Why Neha](#why-neha) · [See it in action](#see-it-in-action) · [How it works](#how-it-works) · [Platforms](#platforms) · [Security & privacy](#privacy-and-security) · [Documentation](#documentation) · [Vision](specs/VISION.md)

![Neha on mobile showing an interactive shopping comparison Card and a one-tap email reply Card](docs/assets/mobile-cards.webp)

## Why Neha

- **Local-only or self-hosted**: Start on your own computer with zero server setup, or self-host for a team with Docker Compose or Kubernetes.
- **Bring your own models and computers**: Connect major, custom, or local LLM providers, and let Bots work on isolated Hosted Computers, your own Local Computer, or SSH hosts—with live [Screen viewing and takeover](docs/screen.md).
- **Continue on your phone**: Pair the [Android app](docs/android.md) directly over your local network or Tailscale, or reach your Space from the Android app or any mobile browser via Tailscale Serve, a self-hosted Relay, or your own domain.
- **Chat on Telegram**: Talk to your Bots, receive deliverables, and answer Approvals directly in [Telegram](docs/channels.md).
- **Share your Bots with others**: Start solo in a 1:1 Chat, expand to shared [Groups](docs/groups.md) and [Boards](docs/boards.md), or share stripped `.neha-bot` [Bot templates](docs/bot-templates.md) offline or via public links.
- **Interactive Cards, Pages, and guardrails**: Bots reply with scannable Cards and versioned [Pages](docs/pages.md) instead of text walls, support [voice](docs/voice.md), Office documents, MCP servers, Skills, and Plugins, keep secrets in a [Vault](docs/vault.md) outside model context, and pause before irreversible actions.
- **Full CLI parity & bilingual UI**: Every action in the web and desktop UI works from the `neha` CLI for scripting and automation; the interface supports English and Simplified Chinese out of the box.

## See it in action

| Inline Cards and interactive Pages | One-tap draft review and decisions |
| --- | --- |
| Scannable Cards with tabs and one-tap actions in Chat, plus full versioned [Pages](docs/pages.md) side by side. ![Neha desktop view with an inline headphone comparison Card alongside an interactive Amazon Headphone Picks Page](docs/assets/hero-desktop.webp) | Clean draft summaries and one-tap choices before sending mail or crossing a boundary ([Email](docs/email.md), [Approvals](docs/approvals.md)). ![Inbox Bot presenting a Reply to Sarah Chen draft Card and a two-option confirmation Card](docs/assets/email-card.webp) |

| Humans and Bots in one Group | Shared four-lane Boards |
| --- | --- |
| Mention Bots in a shared [Group](docs/groups.md) to post structured research Cards in a focused Thread. ![Product Group conversation with a structured User Interviews Card inside the open Thread](docs/assets/team-group.webp) | Bots pick up ready Tasks on a [Board](docs/boards.md) and pause in **Needs attention** whenever a decision waits on you. ![Q2 Plan four-lane Board highlighting a Waiting on you decision Task](docs/assets/product-board.webp) |

## Get started

Download a published build from [GitHub Releases](https://github.com/suraciii/neha/releases), deploy a server with Docker Compose, build from source, or explore Neha with an AI agent.

### Explore with an AI agent

Paste this prompt into your AI agent:

> Read `https://raw.githubusercontent.com/suraciii/neha/main/llms.txt` and introduce Neha to me.

### Desktop and Android

- **macOS** (Apple Silicon & Intel): download `Neha-<version>-mac-arm64.dmg` or `Neha-<version>-mac-x64.dmg` and choose **Start on this computer** for a Local Space, or **Connect to Neha remotely** to join an existing Space. See [Use Neha Desktop](docs/desktop.md).
- **Windows**: download `Neha-Setup-<version>.exe` to run a Local Space or join an existing Space. See [Use Neha Desktop](docs/desktop.md).
- **Android**: install `Neha-<version>-release.apk` and pair by scanning your Space's QR code. See [Use Neha on Android](docs/android.md).

### Linux single binary

```bash
VERSION=2026.12.0
tar -xzf "neha-v${VERSION}-linux-x86_64.tar.gz"
cd "neha-${VERSION}-linux-x86_64"
NEHA_HOME="$HOME/.local/state/neha" ./neha serve
```

Open the one-time `Setup:` link printed on startup to create your account and connect a model provider.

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

### From source

Build and install `neha` and its web client into `~/.local`:

```bash
git clone https://github.com/suraciii/neha.git
cd neha
just doctor && just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

See [Building and verification](docs/building.md) for toolchain requirements.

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
| macOS (`arm64`, `x64`) | `.dmg` / `.zip` desktop app | Experimental | Local Space, desktop client, and Local Computer |
| Windows (`x64`) | `.exe` desktop installer | Experimental | Local Space, desktop client, and Local Computer |

Supported platforms are primary release targets; Experimental platforms ship in releases and build in CI, but may have platform-specific caveats noted in [Install Neha](docs/install.md).

## Privacy and security

Neha collects no telemetry, no usage analytics, and no crash reports. It opens outbound network connections only for features you explicitly configure or enable. See [Privacy](docs/install.md#privacy) for every outbound connection and how to disable it.

We publish clear security boundaries rather than vague promises: Hosted Computers run in containers or sandboxes rather than VMs, Bots sharing one Computer share its working directory, a Local Computer runs as your OS user after explicit consent, and the Vault keeps secrets out of model context rather than defending against a compromised host. See [SECURITY.md](SECURITY.md) for the full threat model, internet hardening checklist, and private vulnerability reporting.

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

Run `just ci` for the full verification suite. See [Building and verification](docs/building.md) and [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

## License

Neha is licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
