# Settings, Models, and Computers

## Sub-features

- `settings-sections`: Opening Settings over the current shell view (`preferences`, `usage`, `models`, `space-usage`, `computers`, `space-computers`, `general`, `vault`, `members`, `notifications`, `channels`, `account`).
- `providers-models`: Adding, previewing, probing, refreshing, and enabling Space or Personal Providers and setting the default Model and thinking level.
- `computers-pairing`: Managing Default/Local, Hosted, and SSH Computers; setting a Local Computer's working directory online; pairing a Local Computer via local ticket or 8-letter pairing code; running `neha computer run`.
- `people-invitations`: Managing Space Members, roles, Space invitation links, and direct invitations on a Hosted Deployment that sends email or offers external sign-in (Space Owner / Admin only).

## How to get to it (user POV)

- Open Settings from the roster footer; each section loads from `ui/src/pages/settings/model/settings.ts` (`SettingsSection`). Legacy mobile history names (`appearance`, `sending`, `catalog`, `invitations`, `devices`) normalize automatically via `normalizeSettingsSection`.
- **Models** (`section: "models"`) hosts both Space and Personal Provider scopes. Verify the connected list and the add action, including an empty scope. From personal **Usage**, the personal Model shortcut must honor the same policy and provider visibility as **Models**.
- **Personal Computers** (`computers`) lists current machines. Open one to check permissions and each Bot's access; a Local Computer shows one **Working directory** row with a monospaced path, **Change**, and the sentence that Bots keep separate folders there and changing the location moves no files. Saving a new directory while the machine is online applies to later Runs and reports where new files go; an offline machine disables editing, and an unsafe choice (filesystem root, Neha configuration directory, another Space's directory) is refused inline with the draft kept. On a phone, go Back to the list, then Back to Settings. Pair two machines with the same name, stop one daemon and revoke the other: only the paired, offline machine stays selectable. Check a remaining grant on the Bot and try saving a rule after its target loses access. Only a confirmed match may be labeled as this device. Use **Add a computer** for pairing or SSH. **Space Computers** (`space-computers`) manages Worker counts, not dollar limits.
- **Usage** and **Usage & Limits** share a period selector. Switch periods and verify that a loading or failed read never relabels the old bill. Compare a Run with its Model calls, check unpriced coverage, and verify narrow-screen amounts without horizontal scrolling. In a shared Space, confirm that clearing a default limit requires a separate confirmation and that regular Members cannot edit limits.
- **Members & invitations** lets an Admin start an invitation. **Shareable link** is the only kind a Local Deployment, or a Hosted Deployment without email delivery or external sign-in, offers; a Hosted Deployment that sends email or offers external sign-in also offers **By email** for a direct invitation that lists its recipient and has no link or QR code. Check the one-time link survives Back, and cancel a role change before confirming one as the Owner. **Account & security** is inline under Settings → Personal only on a Local Deployment; a Hosted Deployment links to the Console's **Account & security**. It groups sign-in controls separately from sessions and device connections.
- CLI entry points:
  - `neha provider add --base-url <url> [--model <name> | --discover] [--personal]`
  - `neha provider preview [--vendor <id> | --base-url <url> (--model <name> | --discover)]`
  - `neha computer pair [--space <url>] [--pairing-code]`, `neha computer pairings`, `neha computer unpair --space <url>`, `neha computer add <code>`, `neha computer create --name <name> [--shared | --exclusive]`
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

Pair live verification with UI and Rust contract checks:

```bash
pnpm --dir ui exec vitest run src/app/App.settings.test.tsx src/app/App.computers.test.tsx
cargo nextest run --locked --all-features -p neha-space billing compute_meter
```

## Gotchas

- Direct invitations are unavailable on a Local Deployment and on a Hosted Deployment without email delivery or external sign-in (`direct_invitations: false`); Space Settings then offers **Shareable link** only. On a Hosted Deployment that offers direct invitations, the recipient still must verify their email before the Console inbox lists the invitation.
- `normalizeSettingsSection` maps legacy `personal-models`, `catalog`, `invitations`, and `devices` entries; keep Android back-stack compatibility verified with `ui/src/app/model/routeContract.test.ts`.
- `computer` modules in `neha-space` must never import `crate::vault` (enforced by `just check-arch`).
- Worker tests requiring Docker or Kubernetes are opt-in (`just test-deploy` audits K8s manifests without needing a cluster).
