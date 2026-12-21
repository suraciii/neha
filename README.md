# Neha

*Neha is here.*

Neha is an open-source AI assistant for everyone. Run it locally on your own computer or self-host it on a server, with your own model providers. Its bots work on real computers—containers, your own machines, or SSH hosts—remember how you work, and keep running in the background while you are away.

[Install](#install) · [Overview](#overview) · [Platforms](#platforms) · [Security](#privacy-and-security) · [Documentation](#documentation) · [Vision](specs/VISION.md)

## Install

Neha runs **locally** on your own computer or **self-hosted** on a server you control. It is in public preview (Beta); back up before updating ([Upgrade a Space](docs/upgrading.md), [known limitations](docs/install.md#known-limitations)).

- **Local**: Run Neha on your own machine with the `linux-x86_64` or `linux-aarch64` archive, a source build, or the experimental Windows desktop installer ([GitHub Releases](https://github.com/suraciii/neha/releases)). You can also reach it from your phone ([Remote access](docs/remote-access.md)).
- **Self-hosted**: Deploy Neha on a Linux server with Docker Compose, the `linux-x86_64` or `linux-aarch64` archive ([Install Neha](docs/install.md)), or [Kubernetes](docs/cluster.md) for always-on use, solo or with a team.

To build and run locally from source:

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

Open the setup link printed on startup to create your account and add a model provider. See [Quick start](docs/quickstart.md) for the first run and [Building and verification](docs/building.md) for build requirements.

## Overview

- **Real computers**: Run bots in Docker or Kubernetes containers, on your own machine, or over SSH—with access to browsers, native apps, shells, and coding tools like Codex or `pi`. Watch a bot's screen live and take control at any time.
- **Always on**: Bots keep memory across conversations, run schedules and command watchers in the background, deliver files and interactive pages, and pause when they need your decision or approval.
- **Solo or team**: Start in a single chat; use groups and boards when work involves teammates or parallel tasks.
- **Models and extensibility**: Works with major model providers as well as custom OpenAI-compatible, Anthropic, and local endpoints. Add capabilities through MCP servers, skills, and plugins, and optionally connect messaging channels such as WeChat.
- **Full CLI parity**: Everything available in the UI also works from the `neha` CLI, making Neha easy to script or drive from other tools.

## Platforms

- **Supported**: Linux (self-hosted or local), Web (PWA), CLI, and Android (APK).
- **Experimental**: Windows (desktop installer) and macOS (source), for local use and the desktop client.

Supported paths are the primary targets; Experimental paths build in CI but may have gaps. See [Install Neha](docs/install.md) for release channels and installation details.

## Privacy and security

Neha collects no telemetry and makes outbound connections only for features you configure or enable. See [Privacy](docs/install.md#privacy) for every network call and how to turn it off.

Hosted computers run in containers rather than VMs, bots sharing a computer share its workspace directory, and the credential vault keeps secrets out of model context rather than defending against a compromised host. See [SECURITY.md](SECURITY.md) for security boundaries, hardening, and vulnerability reporting.

## Documentation

- [Install Neha](docs/install.md) — Deployment paths, release channels, and known limitations.
- [Quick start](docs/quickstart.md) — First run and basic usage.
- [All guides](docs/README.md) — Complete user and operator documentation.
- [Specs](specs/) and [domain language](CONTEXT.md) — Product contracts and shared terms.

## Development

- `crates/` — Rust workspace (server, bot runtime, computer daemon, CLI, relay)
- `ui/` — Web client (SolidJS, TypeScript) served directly by the server
- `apps/` — Desktop (Electron) and Android shells
- `deploy/` — Docker Compose and Kubernetes manifests

Run `just ci` for the full test and lint suite. See [Building and verification](docs/building.md) and [CONTRIBUTING.md](CONTRIBUTING.md) to contribute.

## License

Neha is licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
