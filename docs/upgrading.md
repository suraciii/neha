# Upgrade a Space

This guide covers backing up, upgrading, and rolling back a Local, Standalone, or Cluster Deployment, as well as switching between Beta and Stable release channels.

Every new release migrates the Deployment's databases forward automatically on startup. Neha does not make a backup before migrating and does not support downgrading a migrated database, so always create and verify a backup before upgrading.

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

A Local Computer stores its pairing file (`computer.json`), local MCP configuration (`mcp.json`), and working directory root separately on its own machine—back those up independently if needed.

## Compatibility rules

- **Forward-only data upgrades**: a newer release upgrades databases automatically; an older release refuses to open data written by a newer release.
- **Keep components on the same release**: upgrade the Space binary and its bundled browser client (`./ui`) together, then upgrade paired Local Computer daemons and Worker images to the same release.
- **Desktop and Android apps update independently**: updating the desktop or Android app does not alter a Space's data, and upgrading a Space does not require reinstalling the shell immediately.
- **Beta previews**: read the release notes in [GitHub Releases](https://github.com/suraciii/neha/releases) or [CHANGELOG.md](../CHANGELOG.md) before upgrading a Beta deployment in case a preview release carries special migration notes.

## Replace the build

With the Deployment stopped, update using the same method you used to install ([Install Neha](install.md)):

- **Docker Compose**: update `NEHA_IMAGE_TAG` in `deploy/.env` if pinned, pull the stack images, and also pull the matching `neha-worker` image explicitly (because existing stopped Worker containers keep their previous image until replaced):

  ```bash
  cd deploy
  docker compose pull
  (set -a && . ./.env && set +a && docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-latest}")
  ```

  See [Run a Space in containers](container.md#upgrade) for cleaning up old Worker containers before restarting.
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

## Upgrade Local Computers and Workers

After the Space is running on the new release:

1. **Local Computers**: install the matching `neha` binary on each paired machine and restart `neha computer run` (or its user service). Saved pairings remain valid across normal upgrades.
2. **Hosted Workers**: pull the matching `neha-worker` image and remove stale stopped Worker containers so the Supervisor creates fresh Workers on the new image ([Clean up orphan workers](container.md#clean-up-orphan-workers)).

## Roll back with a snapshot

Because downgrading a migrated database is not supported, roll back by restoring the snapshot you took before upgrading and starting the previous release:

```bash
neha deployment restore --from "$SNAPSHOT" --data "$NEHA_HOME" --force
```

With `--force`, Neha moves the current directory aside to `<data>.before-restore-<timestamp>` before restoring. Restore verifies every file digest before modifying anything.

A restore invalidates all active Sessions, invitations, Worker tokens, and Local Computer pairings for security; Users sign in again and Local Computers pair again after startup.

For Docker Compose deployments, restore file ownership to UID `10001` and remove old Worker containers ([Clean up orphan workers](container.md#clean-up-orphan-workers)) before bringing the stack back up:

```bash
sudo chown -R 10001:10001 data
docker compose up -d
```

## Return to the Stable track

To move from Beta previews back to Stable releases:

1. Turn off **Receive Beta previews** in the Desktop or Android app (and switch `NEHA_IMAGE_TAG=latest` in Docker Compose when ready).
2. Turning off Beta never downgrades an installed version. Because a Stable release (`2026.12.0`) sorts newer than its preceding Betas (`2026.12.0-beta.K`), wait for the next Stable release, back up, and upgrade normally.
3. Never install an older Stable release over data written by a newer Beta; if you need to leave Beta immediately, restore a snapshot taken on the Stable track instead.

## What an upgrade does not do

- It does not create a backup automatically before migrating.
- It does not downgrade databases or binaries.
- It does not back up external S3 buckets or external PostgreSQL instances.
- It does not automatically update remote Local Computer daemons or existing Worker containers.
- It does not overwrite your `.env`, systemd unit, reverse proxy config, or TLS certificates.
