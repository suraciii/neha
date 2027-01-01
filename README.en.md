<div align="center">

<img src="ui/public/icons/icon-512.png" alt="Neha" width="72" />

# Neha

**Neha is here.**

[![Release](https://img.shields.io/github/v/release/suraciii/neha?include_prereleases&style=flat&label=Release&labelColor=525252&color=1f1f1f)](https://github.com/suraciii/neha/releases)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-1f1f1f?style=flat&labelColor=525252)](LICENSE)
[![Clients](https://img.shields.io/badge/Clients-Web%20%C2%B7%20Desktop%20%C2%B7%20Android%20%C2%B7%20CLI-1f1f1f?style=flat&labelColor=525252)](#platforms)

[简体中文](README.md) · **English**

Neha is an open-source, self-hosted AI assistant that runs on your own computer or server with your own models. It does more than answer: Bots turn results into interactive Cards and Pages, and work on real computers to get things done.

[Examples](#examples) · [Key capabilities](#key-capabilities) · [Get started](#get-started) · [How it works](#how-it-works) · [Privacy and security](#privacy-and-security) · [Documentation](docs/README.md) · [Vision](specs/VISION.md)

</div>

![Neha on mobile showing an interactive shopping comparison Card and a one-tap email reply Card](docs/assets/mobile-cards.webp)

## Examples

### Generative UI (GenUI): answers you can use

A Bot does more than write a paragraph. It can turn the result into an interface for your request:

- **Cards**: metrics, comparisons, tabs, progress, and collapsible details; buttons can copy content, put a follow-up into the composer, open a link, or jump to the matching setting.
- **Pages**: complete multi-section reports with version history; share them, export HTML or print/save as PDF, present them full screen, or dock them beside the Chat.
- **Charts**: flowcharts and data charts drawn directly in Chats, Cards, or the Canvas.
- **Interactive views**: with **Settings → Experimental features** enabled, Bots can also generate interactive charts and small tools inside the Chat.

![Neha desktop view with an inline headphone comparison Card alongside an interactive Amazon Headphone Picks Page](docs/assets/hero-desktop.webp)

Try: "Turn this table into a report I can filter and click through."

### Real computers

Bots run commands, read and write files, and use browsers on an isolated Hosted Computer, your Local Computer, or an SSH Computer, and call coding agents such as Claude Code, Codex, or `pi`; Worker-backed Hosted Computers also offer desktop apps. With the experimental Local app control enabled, a Bot can also operate desktop apps on your computer. You can watch their Screen live and take control where supported; when an action crosses a boundary, such as sending email or paying, they stop and ask first.

Try: "Fix the failing tests in this repository and tell me when they pass."

### Groups with humans and Bots

Bring teammates and specialized Bots into a shared [Group](docs/groups.md). Mention a Bot in a Thread to research or draft while everyone keeps the context.

![Product Group conversation with a structured User Interviews Card inside the open Thread](docs/assets/team-group.webp)

Try: "Turn these user interviews into a Card and post it to the product Group."

### Boards

When work branches into parallel tracks, organize it on a four-lane [Board](docs/boards.md). Bots pick up ready Tasks automatically and pause in **Needs attention** whenever a decision waits on you.

![Q2 Plan four-lane Board highlighting a Waiting on you decision Task](docs/assets/product-board.webp)

Try: "Split the Q2 plan into Tasks and let the Research and Email Bots work in parallel."

## Key capabilities

- **Generative UI (GenUI)**: Cards, Pages, charts, and interactive views (experimental) turn results into interfaces you can see and click; Pages keep versions and can be shared and exported, while Card buttons can copy content, put a follow-up into the composer, or open links.
- **Real computers and live screen control**: Bots run commands, read and write files, and use browsers inside isolated Hosted Computers, on your Local Computer, or over SSH; Worker-backed Hosted Computers also offer desktop apps, and Bots can call coding agents such as Claude Code, Codex, or `pi`. You can [watch a Bot's screen live and take control where supported](docs/screen.md).
- **Memory, Automations, and Approvals**: Bots keep Memory across conversations, run scheduled Automations and command watchers in the background, and pause for your [Approval](docs/approvals.md), Question, or Credential request when an action crosses a boundary (such as sending [email](docs/email.md)).
- **Vault isolation**: Store logins, API keys, and personal details in the Space [Vault](docs/vault.md). Secrets are injected only into approved tool executions and scrubbed before any output reaches the model.
- **Solo and team**: Start in a one-to-one Chat with your Primary Bot; expand to shared [Groups](docs/groups.md), [Boards](docs/boards.md), Tasks, and shared Bots whenever work involves teammates or parallel tracks, or share stripped `.neha-bot` [Bot templates](docs/bot-templates.md) offline or via public links.
- **Models and extensions**: Connect major model providers, custom OpenAI-compatible or Anthropic endpoints, and local models. Extend Bots with MCP servers, Skills, and Plugins.
- **Clients and remote access**: Access your Space from Web, Desktop, [Android](docs/android.md), the `neha` CLI for scripts and terminal workflows, or [WeChat and Telegram](docs/channels.md), over local or Tailscale encrypted Direct Access, a self-hosted Relay, Tailscale Serve, or your own HTTPS reverse proxy. The interface supports Simplified Chinese and English out of the box.

## Get started

To try Neha on your own machine, download the desktop app (currently experimental) or the Linux archive. On a phone, install the Android app to connect to a Local or Hosted Space. For an always-on Space reachable from your phone anywhere, deploy with Docker Compose. Release builds are published on [GitHub Releases](https://github.com/suraciii/neha/releases); see [Install Neha](docs/install.md#release-channels) for Nightly builds and release channels.

### Explore with an AI agent

Paste this prompt into your AI agent:

> Read `https://raw.githubusercontent.com/suraciii/neha/main/llms.txt` and introduce Neha to me.

### Desktop and Android

- **macOS** (Apple Silicon, experimental): download `Neha-<version>-mac-arm64.dmg` and choose **Start on this computer** for a Local Space, or **Connect to Neha remotely** to join an existing Space. See [Use Neha Desktop](docs/desktop.md).
- **Windows** (experimental): download `Neha-Setup-<version>.exe` to run a Local Space or join an existing Space. See [Use Neha Desktop](docs/desktop.md).
- **Android**: install `Neha-<version>-release.apk` and connect by scanning your Space's QR code. See [Use Neha on Android](docs/android.md).

### Linux archive

```bash
VERSION=2027.1.0
tar -xzf "neha-v${VERSION}-linux-x86_64.tar.gz"
cd "neha-${VERSION}-linux-x86_64"
NEHA_HOME="$HOME/.local/state/neha" ./neha serve
```

On ARM64 hosts, download `neha-v<version>-linux-aarch64.tar.gz` instead. The archive contains `neha` and its bundled web client. Open the one-time `Setup:` link printed on startup to create your Owner account and connect a model provider.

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

Open the one-time Setup URL to create your Owner account and connect a model provider. If another reverse proxy or load balancer already owns ports 80 and 443, use `docker compose -f compose.yml -f compose.external-proxy.yml up -d` from the first start and set `NEHA_TRUSTED_PROXIES` in `.env` instead of editing `compose.yml`. See [Install Neha](docs/install.md) for full instructions, release channels, and [Kubernetes deployment](docs/cluster.md).

### Verify downloads

Every release binary archive, installer, and APK ships with a GitHub build provenance attestation (and `.sha256` checksums for Linux archives):

```bash
VERSION=2027.1.0
sha256sum -c "neha-v${VERSION}-linux-x86_64.tar.gz.sha256"
gh attestation verify "neha-v${VERSION}-linux-x86_64.tar.gz" --repo suraciii/neha
```

## How it works

```mermaid
flowchart LR
  subgraph Clients["Clients"]
    Web["Web / Desktop / Android"]
    CLI["neha CLI"]
    IM["WeChat / Telegram"]
  end

  subgraph Space["Neha Space (Local or Self-Hosted)"]
    Core["Chats · Groups · Boards · Automations"]
    Safety["Cards · Pages · Approvals · Memory · Vault"]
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
| CLI (`neha`) | Bundled in Linux, macOS, and Windows archives and source builds | Supported | Scripting, terminal workflows, and remote machine pairing |
| Android | Signed `.apk` with in-app updates | Supported | Connecting to Local or Hosted Spaces; Hosted Spaces include Push Relay, while Local and Direct Access Spaces can use a Custom Push Relay or UnifiedPush |
| macOS (`arm64`) | `.dmg` / `.zip` desktop app | Experimental | Local Space, desktop client, and Local Computer |
| Windows (`x64`) | `.exe` desktop installer | Experimental | Local Space, desktop client, and Local Computer |

Supported platforms are primary release targets; Experimental platforms ship in releases and build in CI, but may have platform-specific caveats noted in [Install Neha](docs/install.md).

## Privacy and security

Neha collects no telemetry, no usage analytics, and no crash reports. It opens outbound connections only for features it needs or you configure: packaged desktop and Android apps check for updates by default, and the model catalog refreshes every 24 hours by default. See [Privacy](docs/install.md#privacy) for every outbound connection and how to disable it.

Neha's security boundaries are explicit: Hosted Computers run in containers or sandboxes rather than VMs; each Bot on the same Computer has its own working directory but can read and change the others' files; a Local Computer runs as your OS user after explicit consent; and the Vault keeps secrets out of model context rather than defending against a compromised host. See [SECURITY.md](SECURITY.md) for the full threat model, internet hardening checklist, and private vulnerability reporting.

## Documentation

- [Install Neha](docs/install.md) — Compare deployment paths, release channels, download verification, privacy, and known limitations.
- [Quick start](docs/quickstart.md) — Start a Space, connect a model provider, and work with your first Bot in minutes.
- [Cards, Pages, and interactive views](docs/pages.md) — Ask a Bot for interactive results, then preview, share, and export them.
- [Use Neha Desktop](docs/desktop.md) — Run a Local Space, switch Spaces, and configure remote access on macOS and Windows.
- [Use Neha on Android](docs/android.md) — Install the APK, pair by QR or Direct Access, and configure notifications.
- [All guides](docs/README.md) — Complete user, integration, and operator documentation.
- [Specs](specs/) and [domain language](CONTEXT.md) — Product vision, contracts, and shared terms.

## Community and support

- **Questions & ideas**: open a [Feature request](https://github.com/suraciii/neha/issues/new?template=feature_request.yml) or browse [GitHub Issues](https://github.com/suraciii/neha/issues).
- **Bug reports**: file a [Bug report](https://github.com/suraciii/neha/issues/new?template=bug_report.yml) (include `neha diagnostics` output when reporting server issues; it strips private content. To inspect one Run or Chat, use `neha diag run` or `neha diag chat`).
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
