# Settings, Models, and Computers

## Sub-features

- `settings-sections`: Opening Settings over the current shell view (`preferences`, `usage`, `models`, `space-usage`, `computers`, `space-computers`, `general`, `vault`, `members`, `notifications`, `channels`, `account`).
- `providers-models`: Adding, previewing, probing, refreshing, and enabling Space or Personal Providers and setting the default Model and thinking level.
- `computers-pairing`: Managing Default/Local, Hosted, and SSH Computers; pairing a Local Computer via local ticket or 8-letter pairing code; running `neha computer run`.
- `people-invitations`: Managing Space Members, roles, and Space invitation links (Space Owner / Admin only).

## How to get to it (user POV)

- Open Settings from the roster footer; each section loads from `ui/src/pages/settings/model/settings.ts` (`SettingsSection`). Legacy mobile history names (`appearance`, `sending`, `catalog`, `invitations`, `devices`) normalize automatically via `normalizeSettingsSection`.
- **Models** (`section: "models"`) hosts both Space and Personal Provider scopes. Verify the connected list and the add action, including an empty scope. From personal **Usage**, the personal Model shortcut must honor the same policy and provider visibility as **Models**.
- **Personal Computers** (`computers`) lists current machines. Open one to check permissions and each Bot's access. On a phone, go Back to the list, then Back to Settings. Pair two machines with the same name, stop one daemon and revoke the other: only the paired, offline machine stays selectable. Check a remaining grant on the Bot and try saving a rule after its target loses access. Only a confirmed match may be labeled as this device. Use **Add a computer** for pairing or SSH. **Space Computers** (`space-computers`) manages Worker counts, not dollar limits.
- **Usage** and **Usage & Limits** share a period selector. Switch periods and verify that a loading or failed read never relabels the old bill. Compare a Run with its Model calls, check unpriced coverage, and verify narrow-screen amounts without horizontal scrolling. In a shared Space, confirm that clearing a default limit requires a separate confirmation and that regular Members cannot edit limits.
- **Members & invites** lets an Admin start an invitation. Check the one-time link survives Back, and cancel a role change before confirming one as the Owner. **Account & security** groups sign-in controls separately from sessions and device connections.
- CLI entry points:
  - `neha provider add --base-url <url> [--model <name> | --discover] [--personal]`
  - `neha provider preview [--vendor <id> | --base-url <url> (--model <name> | --discover)]`
  - `neha computer pair [--space <url>] [--pairing-code]`, `neha computer pairings`, `neha computer unpair --space <url>`, `neha computer add <code>`, `neha computer create --name <name> [--shared | --exclusive]`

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

- `normalizeSettingsSection` maps legacy `personal-models`, `catalog`, `invitations`, and `devices` entries; keep Android back-stack compatibility verified with `ui/src/app/model/routeContract.test.ts`.
- `computer` modules in `neha-space` must never import `crate::vault` (enforced by `just check-arch`).
- Worker tests requiring Docker or Kubernetes are opt-in (`just test-deploy` audits K8s manifests without needing a cluster).
