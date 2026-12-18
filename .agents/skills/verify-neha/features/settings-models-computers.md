# Settings, Models, and Computers

## Sub-features

- `settings-sections`: Opening Settings over the current shell view (`preferences`, `usage`, `models`, `space-usage`, `computers`, `space-computers`, `general`, `vault`, `members`, `notifications`, `channels`, `account`). A single-Member Local Space (a personal Local Space, including one with Remote Access on) renders one flat list without Personal/Space headings in the order Preferences, Models, Computers, Approvals, Channels, Vault, Notifications, Usage, Devices & security; General, Members, Usage & Limits, and Space Computers stay hidden, and the Automations pause switch lives in Preferences → Synced across all devices. In that flat space the Computers and Usage rows drop their Personal/My prefixes. A Local Space with more than one Member and every Hosted Deployment keep the two groups.
- `providers-models`: Adding, previewing, probing, refreshing, and enabling Space or Personal Providers and setting the default Model and thinking level.
- `computers-pairing`: Managing Local, Hosted, and SSH Computers; adding this computer to a Space from the desktop app or another machine with a pairing code; setting a Local Computer's working directory online and opening it from the desktop app; renaming a Computer everywhere; the three-tier execution policy; running `neha computer run`; removing a Computer from a Space.
- `people-invitations`: Managing Space Members, roles, Space invitation links, and direct invitations on a Hosted Deployment that sends email or offers external sign-in (Space Owner / Admin only).

## How to get to it (user POV)

- Open Settings from the roster footer; each section loads from `ui/src/pages/settings/model/settings.ts` (`SettingsSection`). Legacy mobile history names (`appearance`, `sending`, `catalog`, `invitations`, `devices`) normalize automatically via `normalizeSettingsSection`.
- **Models** (`section: "models"`) hosts both Space and Personal Provider scopes. Verify the connected list and the add action, including an empty scope. From personal **Usage**, the personal Model shortcut must honor the same policy and provider visibility as **Models**.
- **Computers** (`computers`, shown as **Personal Computers** on a multi-member or Hosted Space) lists current machines. In a personal Local Space, Settings is one flat list without Personal or Space headings and **Computers** is a top-level entry; a multi-member Local Space and a Hosted Deployment keep the Personal and Space groups and the **Personal Computers** label. Open one to check permissions, the execution policy, the working directory, and each Bot's access. On a phone, go Back to the list, then Back to Settings.
  - A Local Computer shows one **Working directory** row with a monospaced path, **Change**, and the sentence that Bots keep separate folders there and changing the location moves no files. In the desktop app on this machine's paired Local Computer, the row also shows **Open** beside **Change**; **Open** opens the saved folder in the file manager, and a failure leaves **The folder could not be opened. Open it from your file manager instead.** on the row. A browser and another machine show no **Open**. **Change** opens `input[name="computer_workspace"]`; saving a new directory while the machine is online applies to later Runs and reports where new files go, while an offline machine disables **Change** and says **You can change this when the computer is online.** An unsafe choice (filesystem root, Neha configuration directory, another Space's directory) is refused inline with the draft kept.
  - In the desktop app, a remote Space this computer was not added to shows a top card with **Add this computer to {space}** (narrow: **Add this computer**); accepting the native consent dialog pairs and starts this computer, the card disappears, and the row carries the **This computer** badge. The desktop launcher and Spaces menu also mark remote Spaces this computer serves with **This computer**; the Local Space is already named This computer.
  - **Add a computer** adds another machine or an SSH Computer. In a browser (no desktop bridge), the list starts with **Add this computer (recommended)**, which explains downloading the Neha desktop app from GitHub Releases for one-click setup, then **Add another computer or server (command line)**, **Connect over SSH**, and **Create a Hosted Computer** when the Space provides Hosted Computers. In the desktop app the recommended download card is absent and the remaining options are the same.
  - **Add another computer or server (command line)** (pairing code) shows the copyable `neha computer pair --space <origin>` command, the code field, and a hint to run `neha computer service install` on Linux or `neha computer run` on the target machine. Submitting a valid code opens the new Computer's detail page directly instead of returning to the list; the Primary Bot is already granted access, and an offline machine shows the command to bring it online.
  - **Rename**, where offered, in a Computer's menu changes the name on the Space (`computer_rename`) so every client sees it; there is no device-only **Name on this device** alias. **Remove from {space}** (or **Remove from this Space**) confirms with one unified hint: "After removal, this computer disconnects from the current Space; any Bot that ran on it needs another computer." There is no **Unpair computer**, **Reconnect**, or **Offline · Paired** state.
  - The **Execution policy** offers only **Run directly** (`allow`), **Ask once** (`ask_first`), and **Ask every time** (`ask_every`); the retired paused tier is gone. The **Run directly** hint reads "Runs your routine actions directly; still asks before changing files or running commands after reading external content." A policy change saves in place.
  - A denied Accessibility or Screen Recording permission on an online owner Local Computer shows **Request permission** and **Open settings**. The Windows permission hint appears only on Windows, and the permission copy asks to restart Neha if access does not take effect right away.
  - Pair two machines with the same name, stop one daemon and remove the other: only the paired, offline machine stays selectable. Check a remaining grant on the Bot and try saving a rule after its target loses access. Only a confirmed match may be labeled as this device. **Space Computers** (`space-computers`) manages Worker counts, not dollar limits.
- **Usage** and **Usage & Limits** share a period selector. Switch periods and verify that a loading or failed read never relabels the old bill. Compare a Run with its Model calls, check unpriced coverage, and verify narrow-screen amounts without horizontal scrolling. In a shared Space, confirm that clearing a default limit requires a separate confirmation and that regular Members cannot edit limits.
- **Members & invitations** lets an Admin start an invitation. **Shareable link** is the only kind a Local Deployment, or a Hosted Deployment without email delivery or external sign-in, offers; a Hosted Deployment that sends email or offers external sign-in also offers **By email** for a direct invitation that lists its recipient and has no link or QR code. Check the one-time link survives Back, and cancel a role change before confirming one as the Owner. A personal Local Space hides Members and invitations; inviting someone there uses the CLI so the Space becomes multi-member and the full collaboration Settings returns. **Account & security** is inline under Settings → Personal on a multi-member Local Deployment and titled **Devices & security** in a personal Local Space, where Connect phone, Terminal sign-in, and Sessions lead and **Password & sign-in** folds passkeys, Authenticator, and the password (still shown on a loopback-only personal Local Space); a Hosted Deployment links to the Console's **Account & security**. When Neha Desktop starts a personal Local Space, the Owner is created without a password with the OS username and the app signs itself in; set a password under **Password & sign-in** to sign in from another browser or the terminal. Neha Desktop's **Local Computer → Open Local Space in Browser** signs the system browser in with a one-use handoff; after a restart or cookie loss the app restores its own Session from the 0600 `desktop-session.ticket` at `<config>/spaces/<browser-host-key>/desktop-session.ticket` (a sibling folder key to the per-Space `spaces/<space-home-key>/local-computer.ticket`, both inside the protected configuration directory). Setting a password, binding a passkey or confirmed Authenticator, or admitting a second Member withdraws the ticket and deletes the file.
- CLI entry points:
  - `neha provider add --base-url <url> [--model <name> | --discover] [--personal]`
  - `neha provider preview [--vendor <id> | --base-url <url> (--model <name> | --discover)]`
  - `neha computer pair [--space <url>] [--pairing-code]`, `neha computer pairings`, `neha computer unpair --space <url>`, `neha computer add <code>`, `neha computer create --name <name> [--shared | --exclusive]`, `neha computer policy <computer-id> allow|ask-first|ask-every`, `neha computer revoke <computer-id>`
  - `neha computer update <id> --workspace <path>` (Local Computer working directory or SSH default remote directory)

## Driving it with control-neha

```bash
STATE=/tmp/neha-verify-state.json

node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"

# Verify Provider and Computer CLI surfaces against the real binary
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- provider add --help
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- computer --help

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Pair live verification with UI, desktop, and Rust contract checks:

```bash
pnpm --dir ui exec vitest run src/app/App.settings.test.tsx src/app/App.computers.test.tsx src/pages/settings/ui/settings/ComputersSection.test.tsx src/pages/chat/ui/botPanel/ComputerTab.test.tsx
node --test apps/desktop/test/tray.test.js apps/desktop/test/computer-controllers.test.js apps/desktop/test/workspace-bridge.test.js
cargo nextest run --locked --all-features -p neha-space billing compute_meter
```

## Gotchas

- Direct invitations are unavailable on a Local Deployment and on a Hosted Deployment without email delivery or external sign-in (`direct_invitations: false`); Space Settings then offers **Shareable link** only. On a Hosted Deployment that offers direct invitations, the recipient still must verify their email before the Console inbox lists the invitation.
- `normalizeSettingsSection` maps legacy `personal-models`, `catalog`, `invitations`, and `devices` entries; keep Android back-stack compatibility verified with `ui/src/app/model/routeContract.test.ts`.
- The browser's **Add this computer (recommended)** card links to GitHub Releases; the actual one-click pairing happens in the desktop app's **Add this computer to {space}** card, which shows only when the Space does not list this machine yet.
- A dropped desktop Local Computer daemon retries on its own with bounded backoff; a refused credential or **Quit Neha** stops it. Closing the window hides Neha to the menu bar or tray and shows a one-time notice; the tray and **Local Computer** menu show read-only status and offer **Open Local Space in Browser**. The Local Space's own machine has no Remove action.
- **Open** and **Open folder** are desktop-only for this machine's paired Local Computer and reuse the shell's saved workspace action; a browser and another Computer show neither. A refusal stays on the row as **The folder could not be opened. Open it from your file manager instead.**
- `computer` modules in `neha-space` must never import `crate::vault` (enforced by `just check-arch`).
- Worker tests requiring Docker or Kubernetes are opt-in (`just test-deploy` audits K8s manifests without needing a cluster).
