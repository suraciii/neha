# Backup, Restore, and Offline CLI Recovery

## Sub-features

- `deployment-backup-verify`: Creating a manifest-hashed snapshot of a stopped `NEHA_HOME` via atomic `.partial` staging and verifying every file hash.
- `deployment-restore`: Restoring a verified snapshot, invalidating Sessions/Vault-issued tokens, requiring Local Computers to re-pair, and preserving the prior directory as `<data>.before-restore-<UTC>` under `--force`.
- `offline-account-recovery`: Resetting a locked-out Account's password (`--password-stdin` or hidden terminal prompt) or removing its Authenticator while the deployment is stopped.
- `device-connect-cli`: Signing in a remote CLI (`neha login --device-code`) or connecting a phone browser (`neha connect-qr [--watch]`).

## How to get to it (user POV)

- Offline operator recovery runs directly through the `neha` CLI with `neha serve` stopped:
  - `neha deployment backup --data <dir> --to <snapshot> [--allow-running]`
  - `neha deployment verify --from <snapshot>`
  - `neha deployment restore --from <snapshot> --data <dir> [--force]`
  - `neha deployment reset-password --account <user-or-email> [--data <dir>] [--password-stdin]`
  - `neha deployment reset-authenticator --account <user-or-email> [--data <dir>]`
- Interactive remote auth uses `neha login --device-code` and `neha connect-qr [--watch]` (requires external HTTPS origin or Remote Access enabled).

## Driving it with control-neha

```bash
STATE=/tmp/neha-verify-state.json
EVIDENCE=/tmp/neha-verify-backup

node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE"
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"

# Runs real stop -> backup -> verify -> restore --force -> restart -> POST /api/host/login -> GET /api/host/me
node .agents/skills/verify-neha/control-neha.mjs smoke --state "$STATE" --evidence-dir "$EVIDENCE" --server-only

# Inspect CLI offline recovery surface
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- deployment --help

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Observed success: `proof.json` reports `checks.deployment_backup.exitCode === 0`, `checks.deployment_verify.exitCode === 0`, `checks.deployment_restore.exitCode === 0`, and `checks.loginAfterRestore.status === 200` matching the original Owner `accountId`.

## Gotchas

- `neha deployment backup` and `restore` require the deployment to be stopped (unless `--allow-running` skips `*.pid`/`*.sock`); `control-neha.mjs smoke` stops `neha serve` cleanly before backing up.
- `restore --force` writes a sibling `<home>.before-restore-<UTC>` directory next to `NEHA_HOME`; `control-neha.mjs teardown` cleans those siblings automatically when removing disposable homes.
- `neha deployment reset-password` never accepts a password on the command line (enforced by `cli_exposes_no_raw_secret_value_flags`); use `--password-stdin` in automation.
