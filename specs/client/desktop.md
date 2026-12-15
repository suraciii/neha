# Desktop client

## Why

Installing Neha on a laptop lets someone start chatting on their computer with one click—no terminal or server setup. They can also switch between Local and Hosted Spaces while keeping Local Computers paired and tray controls handy.

## Why this way

- **Zero-friction Local start**: With no saved Spaces, the app offers a calm welcome to start locally; Users can also connect remotely by address or invitation link. The first Local Space start at Ask first shows an explicit acknowledgment that Bots run natively as the system user, sets `Allow`, and offers an optional default project folder.
- **Three-tier renderer isolation**: Only bundled `neha://ui` views (launcher and Space picker) are trusted with saved Space lists, Remote Access, and updater IPC. Saved Space views run sandboxed with only a narrow per-Space bridge, and Console views or foreign pages get no bridge.
- **Background-friendly lifecycle**: Closing the window hides to the macOS menu bar or Windows tray so Local Space and Local Computers keep working; explicit quit cleanly stops both.
- **Per-Space Local Computer isolation**: Hosted Spaces never auto-start a Local Space or Local Computer. Each paired Space owns its own credential, controller, and sibling Workspace so removing one never affects another.

## Principles

- **No silent privilege actions**: The shell MUST NEVER silently create the Space Owner, sign in, pair this machine with another Space, or install a downloaded update on close. Opening a Local Space starts and pairs that Space's own machine; its Bots run natively only under the owner's execution policy, which the owner MAY change or pause in Settings.
- **Narrow native folder picker**: The desktop shell MUST authorize folder picking only for a Local Space view or a Space paired to this machine. Multi-Space roots and foreign pages MUST NOT receive a folder or the native dialog.
- **System browser for remote sign-in**: Cross-origin sign-in and invitation handoffs open in the system browser rather than inside a Space view. Host cookies and pairing tokens stay strictly out of renderers.
- **Safe, explicit updates**: Updates come only from official GitHub Releases, require explicit User confirmation, stop running Local Computers first, and atomically back up local Space databases before replacing the app.
- **Native desktop notices**: Desktop uses OS notifications honoring Mutes and omitting work content rather than Web Push.

## Gaps

- Saved **Spaces** lists belong to one computer; another device adds its Spaces again.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
