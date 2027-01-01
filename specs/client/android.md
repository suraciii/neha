# Android client

## Why

Users want to check Bots, answer Approvals or Questions, watch Screens, and message their Primary Bot from a phone. They expect clean switching across saved Spaces, QR Space entry, and native Back behavior.

## Why this way

- **Thin native shell over the same web client**: Wrapping the Space web client in WebView keeps feature parity automatic. The shell adds a native Space chooser, saved Spaces, and system Back.
- **Aligned navigation history**: System Back unwinds overlays, Settings, and Chat routes using the web client's history contract (enforced by `just ui-check`), leaving the app only from the root surface.
- **Chrome Custom Tabs for sign-in, system browser for external links**: External OIDC sign-in, Space invitations, and MCP plugin sign-in open in Chrome Custom Tabs, falling back to the system browser. MCP sign-in returns through `neha://auth-done` via its one-time ticketed bind link; bridge-free WebView overlays handle same-deployment account linking and ticketless fallback flows, and unrelated links open externally.
- **Encrypted background notifications**: Per-Space push ships built-in delivery with UnifiedPush as an optional alternative, keeping end-to-end Web Push encryption without proprietary push SDKs.
- **Native Direct P2P transport**: Reaching a Local Space directly runs through a native peer-to-peer bridge inside the shell, keeping Space WebView isolation intact.

## Principles

- **Zero privileged native bridge to Spaces**: Space pages in WebView receive no privileged bridge to saved Spaces or shell controls. Space selection stays strictly inside the shell chooser.
- **Space top inset ownership**: the Space WebView draws under the status bar with the real top system-bar and display-cutout inset where delivered; otherwise it keeps the native top inset.
- **Unreachable Spaces fail gracefully**: An offline or unreachable Space stays recoverable without trapping the User out of switching to other saved Spaces.
- **Deployment catalog parity**: A signed-in Hosted Android shell merges the active Spaces of its deployment, so another device shows them without adding each one again.
- **Verified direct updates**: Official GitHub Release updates verify size and SHA-256 before offering installation and never auto-install silently.

## User stories

- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
