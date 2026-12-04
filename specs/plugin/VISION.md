# Plugin

## Why

A User wants a Bot that can use Context7, Linear, or Notion without leaving Neha. Separate setup tasks hide what a Space added and make shared use harder.

One Package gives those tools and any Skills they bring a single place in the product.

## What

A Plugin is a package that adds MCP tools and Skills to Bots. Neha embeds a read-only official index that works without configuration.

Admins manage Packages. Users connect their own credentials and enable components for Bots they own.

## Why this way

One Package keeps the tools and instructions that belong together. A built-in index gives a new Space useful capabilities without setup.

User-owned credentials and Bot bindings keep shared Packages personal where needed.

## Principles

- **Packages extend Bots.** A Package adds MCP tools and Skills.
- **Official by default.** The built-in index is embedded, read-only, and enabled without configuration.
- **Admins manage the Space.** Only Admins install, update, remove, enable, or disable Packages.
- **Everyone can see what was added.** Every signed-in User reads the index and installed Package details.
- **Users stay in control.** Users connect their own credentials and enable components for Bots they own.
- **Credentials stay private.** MCP credentials enter the Vault and never enter a Bot's context.
- **Updates preserve use.** An update keeps matching component identities, credentials, Bot bindings, and Approval rules.
- **Neha stays itself.** Packages extend a Bot's tools and Skills while Neha's built-in parts stay fixed.

## What this enables

- A new Space reaches official MCP services without configuring an index.
- A Bot uses tools and Skills from one Package in one flow.
- A User connects their own account and chooses which owned Bots use a Package.
- An Admin updates a Package without losing credentials, Bot bindings, or Approval rules.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done) — MCP tools and Skills help a Bot get work done.
- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule) — Enabled tools and Skills also serve scheduled work.
- [S3 · A team in the open](../USER-STORIES.md#s3--a-team-in-the-open) — Bots in a Group use the Package capabilities their owners enabled.
