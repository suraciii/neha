<div align="center">

<img src="ui/public/icons/icon-512.png" alt="Neha" width="72" />

# Neha

**Neha is here.**

[![Release](https://img.shields.io/github/v/release/suraciii/neha?include_prereleases&style=flat&label=Release&labelColor=525252&color=1f1f1f)](https://github.com/suraciii/neha/releases)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-1f1f1f?style=flat&labelColor=525252)](LICENSE)
[![Clients](https://img.shields.io/badge/Clients-Web%20%C2%B7%20Desktop%20%C2%B7%20Android%20%C2%B7%20CLI-1f1f1f?style=flat&labelColor=525252)](#get-started)

[简体中文](README.md) · **English**

Neha is an open-source, self-hosted AI assistant that runs on your own computer or server with your own models. It does more than answer: Bots turn results into interactive Cards and Pages, and work on real computers to get things done.

[Get started](#get-started) · [Documentation](docs/README.md) · [Vision](specs/VISION.md)

</div>

![Neha desktop view with an inline headphone comparison Card alongside an interactive Amazon Headphone Picks Page](docs/assets/hero-desktop.webp)

## What it does

- **Generative UI (GenUI)**: Cards, Pages, charts, and interactive views (experimental) turn results into interfaces you can see and click; Pages keep versions and can be shared and exported, while Card buttons can copy content, put a follow-up into the composer, or open links.
- **Real computers**: Bots run commands, read and write files, and use browsers on a Hosted Computer, your Local Computer, or an SSH Computer, and call coding agents such as Claude Code, Codex, or `pi`; you can watch the Screen live and take control where supported.
- **Always on**: Bots keep Memory across conversations, run scheduled Automations and command watchers, and ask before boundary actions such as sending email or paying.
- **Solo and team**: Start in a one-to-one Chat with your Primary Bot, then expand to Groups, Boards, Tasks, and shared Bots.
- **Models and clients**: Connect major model providers, custom endpoints, and local models; extend Bots with MCP servers, Skills, and Plugins; use Web, Desktop, Android, the `neha` CLI, and WeChat or Telegram.

Try saying:

- "Turn this table into a report I can filter and click through."
- "Fix the failing tests in this repository and tell me when they pass."
- "Split the Q2 plan into Tasks and let the Research and Email Bots work in parallel."

## Get started

Download the desktop app (macOS/Windows, experimental), the Android app, or the Linux archive; for an always-on Space reachable from your phone, use Docker Compose. See [Install Neha](docs/install.md) for full instructions, release channels, and download verification.

Start from the Linux archive:

```bash
VERSION=2027.1.0
tar -xzf "neha-v${VERSION}-linux-x86_64.tar.gz"
cd "neha-${VERSION}-linux-x86_64"
NEHA_HOME="$HOME/.local/state/neha" ./neha serve
```

Open the one-time `Setup:` link printed on startup to create your Owner account and connect a model provider.

## Documentation

- [Install Neha](docs/install.md) — deployment paths, release channels, download verification, and known limitations.
- [Quick start](docs/quickstart.md) — start a Space, connect a model provider, and work with your first Bot.
- [Cards, Pages, and interactive views](docs/pages.md) — Generative UI and interactive views.
- [Use Neha Desktop](docs/desktop.md) and [Use Neha on Android](docs/android.md).
- [All guides](docs/README.md).

## Development

Build and run from source:

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

Run `just ci` for the full verification suite. See [Building and verification](docs/building.md) and [CONTRIBUTING.md](CONTRIBUTING.md); product specs and domain language live in [specs/](specs/) and [CONTEXT.md](CONTEXT.md). Questions and ideas go to [GitHub Issues](https://github.com/suraciii/neha/issues); report security vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

Neha is licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
