# Plugin

## Why

A User wants a Bot that can use Context7, Linear, or Notion without leaving Neha. Separate setup tasks hide what a Space added and make shared use harder.

One Plugin gives those tools and any Skills they bring a single place in the product.

## What

A Plugin is an installable unit that adds MCP tools and Skills to Bots. Neha embeds a read-only official Plugin index that works without configuration.

Admins manage Plugins. Users connect their own credentials and enable components for Bots they own.

## Why this way

One Plugin keeps the tools and instructions that belong together. A built-in Plugin index gives a new Space useful capabilities without setup.

User-owned credentials and Bot bindings keep shared Plugins personal where needed.

## Principles

- **Plugins extend Bots.** A Plugin adds MCP tools and Skills.
- **Official by default.** The built-in Plugin index is embedded, read-only, and enabled without configuration.
- **Admins manage the Space.** Only Admins install, update, remove, enable, or disable Plugins.
- **Everyone can see what was added.** Every signed-in User reads the Plugin index and installed Plugin details.
- **Users stay in control.** Users connect their own credentials and enable components for Bots they own.
- **Credentials stay private.** MCP credentials enter the Vault and never enter a Bot's context.
- **Updates preserve use.** An update keeps matching component identities, credentials, Bot bindings, and Approval rules.
- **Neha stays itself.** Plugins extend a Bot's tools and Skills while Neha's built-in parts stay fixed.

## What this enables

- A new Space reaches official MCP services without configuring a Plugin index.
- A Bot uses tools and Skills from one Plugin in one flow.
- A User connects their own account and chooses which owned Bots use a Plugin.
- An Admin updates a Plugin without losing credentials, Bot bindings, or Approval rules.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done) — MCP tools and Skills help a Bot get work done.
- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule) — Enabled tools and Skills also serve Automations.
- [S3 · A team in the open](../USER-STORIES.md#s3--a-team-in-the-open) — Bots in a Group use the Plugin capabilities their owners enabled.
