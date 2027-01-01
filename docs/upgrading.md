# Upgrade a Space

This guide covers backing up, upgrading, and rolling back a Local, Standalone, or Cluster Deployment, as well as moving between the Release, Beta, and Nightly release channels.

Local SQLite deployments and Standalone PostgreSQL deployments (`NEHA_DEPLOYMENT_MODE=standalone` with `NEHA_PG_INIT_DATABASE_URL` and `NEHA_PG_RUNTIME_ROLE`) migrate their databases forward automatically on startup across multiple schema versions from the release's required upgrade stop. Cluster deployments use explicit `neha deployment migrate-schema` commands (`--expand`/`--contract` for zero-downtime rolling upgrades, or `--offline` for maintenance-window multi-version jumps). Neha does not make a backup before migrating and does not support downgrading a migrated database, so always create and verify a backup before upgrading.

## Back up the deployment

Identify your Deployment's data directory (`NEHA_HOME` in your systemd unit, environment, or the host directory mounted at `/data` in Docker Compose):

```bash
export NEHA_HOME=/srv/neha
export SNAPSHOT=/srv/neha-backups/neha-backup
```

Stop the Deployment, then create and verify the snapshot:

```bash
neha deployment backup --data "$NEHA_HOME" --to "$SNAPSHOT"
neha deployment verify --from "$SNAPSHOT"
```

`backup` refuses a non-empty target directory and refuses to run while a Space lock is active (pass `--allow-running` only if you accept the risk of an inconsistent snapshot). `verify` checks every file's size and SHA-256 digest against the snapshot manifest. Keep the snapshot until the upgraded Deployment has started cleanly and passed your checks.

Back up external infrastructure separately when used:

- Service configuration and Docker Compose `.env`
- TLS proxy configuration and Caddy certificate volumes
- Your deployment key-encryption key (KEK), if configured
- Objects in an S3-compatible File store ([Storage](storage.md#backup))
- External PostgreSQL databases using `pg_dump` or managed database snapshots ([Storage](storage.md#backup))

For Docker Compose specifics, see [Run a Space in containers](container.md#data-and-backups).

## What the data directory holds

```text
NEHA_HOME/
├── host/
│   ├── host.db        Accounts, Sessions, passkeys, invitations, and Space directory
│   ├── host.key       Host identity key (required to preserve Space memberships)
│   └── config.toml    Optional deployment storage configuration
└── spaces/
    └── <space-id>/
        ├── db/neha.sqlite3             Space database (SQLite deployments)
        ├── secrets/master.key          Space master key (unless sealed by a KEK)
        ├── config.toml                 Space limits, catalog, plugin, and storage settings
        ├── workspaces/<computer>/<bot> Bot folders in the working directory
        ├── blobs/                      Local File bytes and installed Plugin archives
        ├── plugins/ and plugin-data/
        └── state/, cache/, logs/, tmp/
```

Always protect `host/host.key` (or `NEHA_HOST_KEY` in a Cluster) and every Space's `master.key` (or your deployment KEK). Without the matching key, sealed Provider keys, Vault credentials, and Worker secrets cannot be decrypted and recovery will fail.

A Local Computer stores its pairing file (`computer.json`), Computer MCP configuration (`mcp.json`), and working directory root separately on its own machine—back those up independently if needed.

## Compatibility rules

- **Forward-only data upgrades**: Local and Standalone deployments upgrade and contract databases automatically on startup from the release's required upgrade stop; Cluster deployments run `neha deployment migrate-schema --expand` and `--contract` for zero-downtime rolling rollouts or `neha deployment migrate-schema --offline` while all Pods are stopped when jumping across multiple schema versions. An older release always refuses to open data written by a newer release.
- **Keep components on compatible releases**: upgrade the Space binary and its bundled browser client together. Paired Local Computers inside the supported compatibility window keep working with the features both sides support regardless of upgrade order, and refuse remote downgrades; update the older side before relying on a pairing outside that window. Worker images must match the Space and Supervisor.
- **Desktop and Android apps update independently**: updating the desktop or Android app does not alter a Space's data, and upgrading a Space does not require reinstalling the shell immediately.
- **Local Computer update policy**: each Local Computer has an update policy; its owner chooses **Ask me first** or **Update automatically**. Automatic updates wait until no Bot Run is active.
- **Preview releases**: read the release notes in [GitHub Releases](https://github.com/suraciii/neha/releases) or [CHANGELOG.md](../CHANGELOG.md) before upgrading a Beta or Nightly deployment, because a preview release can carry special migration notes.

## Replace the build

With the Deployment stopped, update using the same method you used to install ([Install Neha](install.md)):

- **Docker Compose**: update `NEHA_IMAGE_TAG` in `deploy/.env` if pinned, pull the stack images, and also pull the matching `neha-worker` image explicitly (because existing stopped Workers keep their previous image until replaced):

  ```bash
  cd deploy
  docker compose pull
  (set -a && . ./.env && set +a && docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-latest}")
  ```

  See [Run a Space in containers](container.md#upgrade) for cleaning up old Workers before restarting.
- **Linux archive**: replace the `neha` binary and its sibling `ui/` directory from the new release tarball.
- **From source**: pull the target release tag and run `just install` (or rebuild `neha` and `ui/dist`).

## Start and verify

Start the Deployment again with the same `NEHA_HOME`:

```bash
NEHA_HOME=/srv/neha neha serve
```

Verify health and basic functionality:

```bash
curl --fail http://127.0.0.1:7337/healthz
```

The endpoint returns `ok`. Sign in, open a recent Chat, check a File and a Vault entry, and verify that any paired Local Computers reconnect. If startup fails, check the diagnostic report described in [Diagnostics](diagnostics.md#a-failed-start).

## If a Space refuses to open

Neha opens a Space only when its saved state matches the recorded history. If the saved state is inconsistent or damaged, the Space refuses to start instead of clearing data or replaying history from the beginning.

Restore that Space from the backup you took before upgrading, as described in [Roll back with a snapshot](#roll-back-with-a-snapshot). The Desktop app automatically backs up local Space databases before installing an update, so a Desktop-managed Local Space can be restored from that automatic backup. For Local or Standalone deployments outside the Desktop app, use the snapshot you created with `neha deployment backup`; if the database is external, restore it from your PostgreSQL backup.

## Upgrade Local Computers and Workers

After the Space is running on the new release:

### Local Computer

A Local Computer's daemon is not part of the Space's home. Its saved pairing stays through an update; re-pair only if the ticket expired or the Space was restored from a snapshot.

Keep one Neha daemon process for each Computer home. Without `--space`, that process serves every paired Space; separate homes are needed only when you intend independent daemons.

The engine refuses a new update while `update-pending.json` exists. A pending confirmation or rollback from one Space therefore blocks updates from every Space sharing that Computer home.

When an update is available, open the Computer in **Settings → Computers** or in the Chat's Computer panel and choose **Update**. The page shows the reported stage and keeps the result after the Computer reconnects. The owner can keep **Ask me first** or choose **Update automatically**.

Automatic updates use a 60-second eligibility delay. The Space marks an update failed after 60 minutes without a new progress report; a temporary disconnect does not settle it. The Space does not retry the same failed Computer, target version, and target build automatically, while a new build can try again.

Active work wins across every Space the daemon serves: an update closes a process-wide work gate, waits for all in-flight actions, file reads and writes, Screen sessions, MCP requests, managed process requests, and permission probes, and refuses new work while it waits, downloads, or installs. Existing work is never interrupted; the gate reopens if the update fails.

A Computer that cannot replace itself explains why. Neha does not take over a package manager, a development build, an unsupported platform, or a legacy daemon. A read-only executable directory shows `neha update`; first make Neha's directory writable and stop its daemon. The CLI also refuses while the directory remains read-only.

The CLI uses the same update engine:

```bash
neha update --space https://neha.example.com --check
neha update --space https://neha.example.com
```

The full syntax is `neha update [--space <url|stable-key>] [--check] [--trust-space-builds]`. With one pairing, `--space` is optional; with several, it selects one. `--check` reads the release and changes nothing. An update refuses while any Neha daemon on this machine is running because the CLI cannot see its active Runs; it also refuses when it cannot verify that the daemon locks are clear. Stop every daemon (or its service), run the update, then start the daemon again.

Official and operator releases require a valid signature and matching SHA-256 digest. Official releases always use Neha's built-in key. A Computer installing operator-signed releases needs the same `NEHA_COMPUTER_UPDATE_PUBKEY` in its daemon environment as the Space. If the Space distributes its own build, trust it only when you intend to: pass `--trust-space-builds` for that command, set `NEHA_COMPUTER_TRUST_SPACE_BUILDS=1` for the daemon, or set `trust_space_builds: true` on that Space's entry in `computer.json`. These local opt-ins do not disable signature checks for official or operator releases. The engine checks the new executable before replacement, keeps the previous one, and restores it if the new daemon cannot complete its first handshake within 30 seconds.

A Desktop-managed Computer names the Neha Desktop app instead. The Space refuses the request when its verified release has no usable Desktop artifact. A Space request reaches the shell through the daemon with a short-lived feed ticket and the expected package SHA-256; the Computer credential never reaches Electron. The shell sends the ticket only in the `Authorization` header and never logs it. It hashes the download before marking it ready and again before installation. If a request reaches the shell without both bindings, it uses the ordinary official update feed instead. The shell stops Local Computers and backs up local Space databases before installation. Restarting into the downloaded app remains the User's choice. After 60 minutes without a new progress report, the Space marks the request `handed_off`, clears its in-flight tracking, restores the Computer's normal update status, and retains the last Installing progress with a note to check the Desktop app. It neither marks the update Failed nor records an Auto failure cooldown. Use the Desktop app for the final result.

### Hosted Worker

1. Pull the matching `neha-worker` image and remove stale stopped Workers so the Supervisor creates fresh Workers on the new image ([Clean up orphan workers](container.md#clean-up-orphan-workers)).

## Roll back with a snapshot

Because downgrading a migrated database is not supported, roll back by restoring the snapshot you took before upgrading and starting the previous release:

```bash
neha deployment restore --from "$SNAPSHOT" --data "$NEHA_HOME" --force
```

With `--force`, Neha moves the current directory aside to `<data>.before-restore-<timestamp>` before restoring. Restore verifies every file digest before modifying anything.

A restore invalidates all active Sessions, invitations, Worker tokens, and Local Computer pairings for security; Users sign in again and Local Computers pair again after startup.

For Docker Compose deployments, restore file ownership to UID `10001` and remove old Workers ([Clean up orphan workers](container.md#clean-up-orphan-workers)) before bringing the stack back up:

```bash
sudo chown -R 10001:10001 data
docker compose up -d
```

## Leave Beta or Nightly

Release, Beta, and Nightly are separate tracks:

- **Release** builds use `YYYY.M.N`, publish container images under `:latest` and immutable version tags, and update from the official Release feed.
- **Beta** previews use `YYYY.M.N-beta.K`, publish as GitHub prereleases and as container images under `:beta`, and keep their own track. The Desktop and Android apps have no Beta switch; existing Beta packages keep following the Beta track, and no install downgrades.
- **Nightly** builds test unreleased changes from `main` with desktop and Android version `0.0.<N>-ci.g<sha7>` and `linux/amd64` container images under `:nightly` and `:nightly-YYYYMMDD-g<sha7>`. They follow only the Nightly feed and never switch to Release or Beta automatically.

To leave Beta, wait for the next Release, back up, and upgrade normally; a Release (`2026.12.0`) sorts newer than its preceding Beta (`2026.12.0-beta.K`). To leave Nightly, install a compatible Release build or restore a backup. On Android, install the signed Release APK directly; its version code is larger, so it replaces a signed Nightly build without uninstalling. In Docker Compose, back up first, then change `NEHA_IMAGE_TAG` from `beta` or `nightly` to `latest` (or an exact Release version) and pull the stack. Never install an older Release over data written by a newer Beta or Nightly; if you need to leave immediately, restore a snapshot taken on the Release track.

## What an upgrade does not do

- It does not create a backup automatically before migrating on servers or from the CLI; the Desktop app backs up local Space databases before installing an update.
- It does not downgrade databases or binaries.
- It does not back up external S3 buckets or external PostgreSQL instances.
- Replacing the Space does not by itself update a Local Computer daemon or a Worker image. Use the Computer's update control or `neha update` for the daemon, and the matching Worker image for Hosted Computers.
- It does not overwrite your `.env`, systemd unit, reverse proxy config, or TLS certificates.
