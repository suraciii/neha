# Desktop client

## Why

Installing Neha on a laptop lets someone start chatting on their computer with one click—no terminal or server setup. They can also switch between Local and Hosted Spaces while keeping Local Computers paired and their status visible from the menu bar or tray.

## Why this way

- **Zero-friction Local start**: With no saved Spaces, the app offers a calm welcome to start locally; Users can also connect remotely by address or invitation link. Opening a Local Space pairs without a startup dialog, asks for consent on a Bot's first use in Chat, and keeps a working directory in Settings → Computers.
- **Personal Local Space**: A single-Member Local Space started by the desktop app presents the personal edition without multi-human collaboration controls, while keeping multi-Bot Groups, Threads, and Boards.
- **Tiered renderer isolation**: Bundled launcher, picker, and Local Space recovery views hold shell management access, while the Companion overlay gets only a narrow Point-and-Chat bridge. Saved Space views receive a narrow per-Space bridge, and Console views or foreign pages get none.
- **Background keepalive**: Neha keeps the Local Space and every Space this computer serves online, marking each as **This computer**. The macOS menu bar, Windows tray, and application menu show read-only status; Linux has no tray, and Quit takes this computer offline.
- **Close hides with a notice**: On macOS and Windows, closing the window hides Neha with a one-time keep-running notice unless quit-on-close is enabled. Closing the window on Linux—and explicit quit on every platform—cleanly stops the Local Space and every Local Computer daemon.
- **Per-Space Local Computer isolation**: Hosted Spaces never auto-start a Local Space. Each Space this computer serves owns its own credential, controller, and sibling working directory, so switching or removing one never affects another.
- **Space-requested Desktop updates**: A Space asks a Desktop-managed Computer only after verifying an artifact, with a short-lived digest-bound ticket that never enters logs and no Computer credential in Electron. A Desktop build advertising `desktop_remote_install` MAY automatically install an owner-approved update after SHA-256 verification, writability probe, idle wait, backup, quiesce, and watchdog, reporting stages through the daemon.
- **Optional automatic installation**: A signed Desktop build offers one off-by-default local switch. It installs ready updates only after startup grace, an unskipped and unfailed version, a writable folder, no Space work, remote session, or voice call, and an idle or locked OS.
- **Failed automatic installs pause**: A failed automatic install pauses that version until the owner restarts manually or a newer version arrives. Other devices show the local automatic-install choice read-only.

## Principles

- **No silent privilege actions**: The shell MUST NEVER silently create an Account, sign in to a remote Account, pair another Space, or install an update on close. Starting the personal Local Space explicitly MAY complete its single-User passwordless initialization and local Session; Bots still run only under the owner's execution policy.
- **Narrow local folder access**: The shell MUST authorize folder picking, working-directory opening, and dropped-folder verification only for a Local Space or a paired Space, from the saved pairing. File open and Save As MUST use only the active Space's origin, reveal executables instead of opening them, and give Multi-Space roots or foreign pages no folder or native dialog.
- **System browser for remote sign-in**: Cross-origin sign-in and invitation handoffs open in the system browser rather than inside a Space view. Host cookies and pairing tokens stay strictly out of renderers.
- **Safe, explicit updates**: Updates come from official feeds or a paired Space's verified feed; closing or quitting MUST NOT install, and background checks install only when enabled on this computer. Installing backs up databases and stops local services; legacy shells and administrator-only/read-only folders stop at ready for a menu bar or tray choice, and Nightly refuses Release Space updates.
- **Native desktop notices**: Desktop uses OS notifications honoring Mutes and omitting work content rather than Web Push.

## Gaps

- Local Spaces, standalone Spaces, and separate Deployments are saved per computer; another device adds them again (signed-in Hosted Deployment catalogs sync).

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
