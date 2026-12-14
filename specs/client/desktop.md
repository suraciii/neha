# Desktop client

## Why

Installing Neha on a laptop lets someone start chatting on their computer with one click—no terminal or server setup. They can also switch between Local and Hosted Spaces while keeping Local Computers paired and tray controls handy.

## Why this way

- **Zero-friction Local start**: With no saved Spaces, the app offers a calm welcome to start locally (running a Local Space and fenced Local Computer). Users can also connect remotely via address or invitation link.
- **Three-tier renderer isolation**: Only bundled `neha://ui` views (launcher and Space picker) are trusted with saved Space lists, Remote Access, and updater IPC. Saved Space views run sandboxed with only a narrow per-Space bridge, and multi-Space roots or foreign pages get no bridge.
- **Background-friendly lifecycle**: Closing the window hides to the macOS menu bar or Windows tray so Local Space and Local Computers keep working; explicit quit cleanly stops both.
- **Per-Space Local Computer isolation**: Hosted Spaces never auto-start a Local Space or Local Computer. Each paired Space owns its own credential, controller, and sibling Workspace so removing one never affects another.

## Principles

- **No silent privilege actions**: The shell MUST NEVER silently create the Space Owner, sign in, pair this machine with another Space, or install a downloaded update on close. Opening a Local Space starts and pairs that Space's own machine as local execution infrastructure.
- **System browser for remote sign-in**: Cross-origin sign-in and invitation handoffs open in the system browser rather than inside a Space view. Host cookies and pairing tokens stay strictly out of renderers.
- **Safe, explicit updates**: Updates come only from official GitHub Releases, require explicit User confirmation, stop running Local Computers first, and atomically back up local Space databases before replacing the app.
- **Native desktop notices**: Desktop uses OS notifications honoring Mutes and omitting work content rather than Web Push.

## Gaps

- Saved **Spaces** lists belong to one computer; another device adds its Spaces again.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
