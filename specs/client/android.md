# Android client

## Why

Users want to check Bots, answer Approvals or Questions, watch Screens, and message their Primary Bot from a phone. They expect clean switching across saved Spaces, QR Space entry, and native Back behavior.

## Why this way

- **Thin native shell over the same web client**: Wrapping the Space web client in WebView keeps feature parity automatic. The shell adds a native Space chooser, saved Spaces, and system Back.
- **Aligned navigation history**: System Back unwinds overlays, Settings, and Chat routes using the web client's history contract (enforced by `just ui-check`), leaving the app only from the root surface.
- **In-app isolated WebViews for auth, system browser for external links**: OAuth sign-in and Space invitations open in bridge-free in-app WebView overlays so Space cookies stay shared without exposing shell controls. Unrelated external links open in the system browser.

## Principles

- **Zero privileged native bridge to Spaces**: Space pages in WebView receive no privileged bridge to saved Spaces or shell controls. Space selection stays strictly inside the shell chooser.
- **Unreachable Spaces fail gracefully**: An offline or unreachable Space stays recoverable without trapping the User out of switching to other saved Spaces.
- **Deployment catalog parity**: A signed-in Hosted Android shell merges the active Spaces of its deployment, so another device shows them without adding each one again.
- **Verified direct updates**: Official GitHub Release updates verify size and SHA-256 before offering installation and never auto-install silently.

## Gaps

- Native Android push notifications are not yet implemented.

## User stories

- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
