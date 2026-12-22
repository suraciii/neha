# Neha

[English](README.md) | [简体中文](README.zh-CN.md)

*Neha is here.*

Neha is an open-source, self-hosted AI assistant built for everyday work and real machines. Run it locally on your own computer or self-host it for yourself and your team, using your own model providers. Its Bots work on real computers—isolated containers, your own desktop, or SSH hosts—turn messy tasks into clean interactive Cards and Pages on mobile and desktop, keep running while you are away, and pause whenever they need your approval or decision.

[Get started](#get-started) · [Why Neha](#why-neha) · [See it in action](#see-it-in-action) · [How it works](#how-it-works) · [Platforms](#platforms) · [Security & privacy](#privacy-and-security) · [Documentation](#documentation) · [Vision](specs/VISION.md)

![Neha on mobile showing an interactive shopping comparison Card and a one-tap email reply Card](docs/assets/mobile-cards.webp)

## Why Neha

- **Interactive Cards and Pages, built for mobile and desktop**: Instead of burying you in long text walls, Bots answer with structured inline Cards (metrics, tabs, progress meters, and one-tap actions) and shareable interactive Pages—designed to read and act on in seconds from your phone or desktop.
- **Real computers, live control**: Bots run shells, files, browsers, native apps, and coding tools (such as Codex or `pi`) inside isolated Hosted Computers, on your own Local Computer, or over SSH. Watch a Bot's screen live and take control at any moment.
- **Always on, with human guardrails**: Bots keep Memory across conversations, run scheduled Automations and command watchers in the background, deliver Files and Pages, and pause for your Approval, Question, or Credential request when an action crosses a boundary.
- **Vault that keeps secrets out of model context**: Store credentials and personal details in the Space Vault. Secrets are injected only into approved tool executions and scrubbed from every output the model sees.
- **Solo by default, team when you need it**: Start in a one-to-one Chat with your Primary Bot; expand to shared Groups, Boards, Tasks, and shared Bots whenever work involves teammates or parallel tracks.
- **Your models, your tools, your channels**: Connect major model providers, custom OpenAI-compatible or Anthropic endpoints, and local models. Extend Bots with MCP servers, Skills, and Plugins, export or import offline Bot templates, and talk to your Bots through Web, Desktop, Android, CLI, WeChat, or Telegram.
- **Reach your computer from anywhere**: Pair a phone or laptop over encrypted Direct Access on your local network, or connect through a self-hosted Relay, Tailscale Serve, or your own HTTPS reverse proxy.
- **Full CLI parity & bilingual UI**: Every action available in the browser and desktop UI works from the `neha` CLI for scripting and automation. The interface speaks English and Simplified Chinese out of the box.

## See it in action

### Inline custom Cards and interactive Pages

Ask a Bot to compare options or compile research: it posts a scannable inline Card with tabs and one-tap actions right in Chat, and opens a full versioned [Page](docs/pages.md) side by side when you want deeper detail.

![Neha desktop view with an inline headphone comparison Card alongside an interactive Amazon Headphone Picks Page](docs/assets/hero-desktop.webp)

### One-tap draft review and decisions

Before a Bot sends mail or takes an important step, it presents a clean summary Card alongside one-tap choices so you can confirm or adjust in seconds—on desktop or from your phone. See [Email](docs/email.md) and [Approvals](docs/approvals.md).

![Inbox Bot presenting a Reply to Sarah Chen draft Card and a two-option confirmation Card](docs/assets/email-card.webp)

### Humans and Bots in one Group

Bring teammates and specialized Bots into a shared [Group](docs/groups.md). Mention a Bot to research or draft in a focused Thread while everyone keeps the full context.

![Product Group conversation with a structured User Interviews Card inside the open Thread](docs/assets/team-group.webp)

### Shared Boards that move work forward

Track parallel work on a four-lane [Board](docs/boards.md). Bots pick up ready Tasks automatically and pause in **Needs attention** whenever a decision waits on you.

![Q2 Plan four-lane Board highlighting a Waiting on you decision Task](docs/assets/product-board.webp)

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

## Get started

Download a published build from [GitHub Releases](https://github.com/suraciii/neha/releases), or deploy a server with Docker Compose.

### Desktop and mobile

- **macOS** (Apple Silicon & Intel): download `Neha-<version>-mac-arm64.dmg` or `Neha-<version>-mac-x64.dmg` and choose **Start on this computer** for a Local Space, or **Connect to Neha remotely** to join an existing Space. See [Use Neha Desktop](docs/desktop.md).
- **Windows**: download `Neha-Setup-<version>.exe` to run a Local Space or join an existing Space. See [Use Neha Desktop](docs/desktop.md).
- **Android**: install `Neha-<version>-release.apk` and connect by scanning your Space's QR code. See [Use Neha on Android](docs/android.md).

### Linux single binary

```bash
tar -xzf neha-v<version>-linux-x86_64.tar.gz
cd neha-<version>-linux-x86_64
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
```

Then read `docker compose logs space` for the one-time setup link. See [Install Neha](docs/install.md) for full instructions, release channels, and [Kubernetes deployment](docs/cluster.md).

### Verify downloads

Every release archive, installer, and APK ships with a GitHub build provenance attestation (and `.sha256` checksums for Linux archives):

```bash
sha256sum -c neha-v<version>-linux-x86_64.tar.gz.sha256
gh attestation verify neha-v<version>-linux-x86_64.tar.gz --repo suraciii/neha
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

Build and install from source:

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

Run `just ci` for the full verification suite. See [Building and verification](docs/building.md) and [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

## License

Neha is licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
