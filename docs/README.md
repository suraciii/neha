# Documentation

[English](README.md) | [简体中文](zh-CN/README.md)

User and operator guides for installing, using, extending, and running Neha.

For product vision and architectural contracts, see [specs/](../specs/) and [CONTEXT.md](../CONTEXT.md). For contributor practices and security policy, see [CONTRIBUTING.md](../CONTRIBUTING.md) and [SECURITY.md](../SECURITY.md).

## Start here

- [Install Neha](install.md) — Choose a Desktop installer, Android APK, Linux archive, Docker Compose stack, or source build, and verify downloads.
- [Quick start](quickstart.md) — Start a Space, connect a model provider, chat with your Primary Bot, and run your first tool task.
- [Use Neha Desktop](desktop.md) — Run a Local Space, switch Spaces, manage your Local Computer, and configure Remote Access on macOS and Windows.
- [Use Neha on Android](android.md) — Install the APK, pair by QR or Direct Access, and enable Push Relay (built in on Hosted Spaces) or UnifiedPush notifications.

## Daily work

- [Chat in a Group](groups.md) — Shared conversation history, member management, mentions, replies, parallel Bots, and Group Approvals.
- [Boards and Tasks](boards.md) — Coordinate parallel work with solo or shared Boards, Task threads, a shared Canvas, and a Library.
- [Voice input and read-aloud](voice.md) — Dictate messages, tidy spoken drafts, read replies aloud, and opt into real-time voice conversations.
- [Send and receive Files](files.md) — Attach Files in Chats, download deliverables, and let Bots work with Files.
- [Pages](pages.md) — Ask a Bot for interactive reports and views, preview and share them, and manage versions.
- [Bot templates](bot-templates.md) — Share a Bot as a template, publish a read-only public Bot template link, and import one as a new Bot.
- [Memory](memory.md) — Understand Bot working instructions, Guidelines, and Notes, and view or clear saved memories.
- [Usage, billing, and quotas](usage.md) — Inspect token usage and costs, view folded Run traces, and configure Member limits or hosted credits.

## Computers, tools, and safety

- [Computers](computer.md) — Manage Hosted Computers, pair Local Computers, add SSH Computers, and configure working directories and execution policies.
- [Let a Bot work on its Computer](tools.md) — Understand shell and file tools, per-Bot folders, and execution limits.
- [Web search and page reading](web-search.md) — Let Bots search the web and read pages, choose Automatic, a dedicated backend (DeepSeek Search, Tavily, Brave, or SearXNG), built-in search, or Off, configure Deployment hosted search, and understand the costs, approvals, and limits.
- [Watch and control a Bot's Screen](screen.md) — Watch a Computer's screen live, take control with mouse, keyboard, or touch, and inspect running processes.
- [Approvals](approvals.md) — Review actions before a Bot runs them, set the approval mode and payment confirmation, manage custom preferences, saved permissions, and approval rules, and choose each computer's execution policy.
- [Vault](vault.md) — Store credentials safely outside model context, answer Credential requests, and manage MCP server secrets.

## Automation and integrations

- [Automations](automations.md) — Schedule one-time or recurring work, watch commands for changes, and monitor Firings.
- [Chat channels](channels.md) — Connect WeChat (ClawBot) and Telegram accounts to chat and answer Approvals from your phone.
- [Email](email.md) — Connect IMAP/SMTP, Fastmail, or Gmail mailboxes, review outgoing drafts, and build daily briefings.
- [Skills](skills.md) — Teach Bots reusable workflows and bundled scripts.
- [MCP servers](mcp.md) — Connect Model Context Protocol servers and grant their tools to Bots.
- [Plugins](plugins.md) — Install and manage curated or external Plugins that add Skills and MCP tools.
- [Notifications](notifications.md) — Enable Web Push or native desktop alerts, and mute Bots, Groups, Boards, or Spaces.
- [Feature toggles and experimental features](features.md) — Enable experimental features in Settings and configure deployment feature flags.

## Collaboration and remote access

- [Share a Space with other people](users.md) — Invite teammates, manage Owner, Admin, and Member roles, and share Bots.
- [Reach a Local Space from a phone or another computer](remote-access.md) — Connect via Direct Access, a self-hosted Relay, Tailscale Serve, or a reverse proxy, and pair with a QR code.
- [Run a Neha Relay](relay.md) — Self-host a relay server for public HTTPS access and remote Direct Access.

## Self-hosting and operations

- [Serve a Space on a domain](deploying.md) — Put Caddy or Nginx in front of a Space, run under systemd, and configure limits.
- [Run a Space in containers](container.md) — Deploy a Hosted Space with Docker Compose, Caddy, PostgreSQL, and isolated Workers.
- [Host many Spaces on one deployment](multi-space.md) — Enable multi-Space mode, manage Spaces from the Console, and export or import Spaces.
- [Operate a Neha Cluster](cluster.md) — Run multi-node Kubernetes deployments with HA Supervisors, compute pools, node drains, and backups.
- [Storage](storage.md) — Configure local storage, S3-compatible object stores, PostgreSQL, and Space encryption keys.
- [Upgrade a Space](upgrading.md) — Back up, verify, upgrade, roll back, and move between Release, Beta, and Nightly release channels.
- [Diagnostics](diagnostics.md) — Read structured logs, enable Prometheus metrics, generate redacted support reports, and diagnose a Run or Chat with `neha run diag`.

## Building and contributing

- [Building and verification](building.md) — Toolchain requirements, `just` recipes, packaging, and local test suites.
