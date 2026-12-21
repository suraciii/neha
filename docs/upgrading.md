# Upgrade a Space

This guide replaces a Deployment's build and says what the build does with the Deployment's data. It follows [Install Neha](install.md). A Deployment behind a proxy follows the same steps; [Serve a Space on a domain](deploying.md) covers its proxy. Everything here applies to a Local, Standalone, or Cluster Deployment unless a step names one. A Cluster Deployment keeps its record in PostgreSQL, its File bytes in an S3-compatible store, and its host key in `NEHA_HOST_KEY`; the steps below name those differences where they apply.

A new build starts on the record the last build wrote and migrates it in place. Neha makes no backup before it migrates, so back up first. The backup is also the rollback: an older build cannot open a record a newer build wrote.

## Back up the deployment

Confirm the Deployment's home before you change anything: the `NEHA_HOME` value in its service configuration, such as a systemd unit or the environment it was started with. A Compose Deployment mounts the home at `/data`. Set it once and keep one shell open for the upgrade:

```bash
export NEHA_HOME=/srv/neha
export SNAPSHOT=/srv/neha-backups/2026-12-10
```

Stop the Deployment, then build and verify the snapshot:

```bash
neha deployment backup --data "$NEHA_HOME" --to "$SNAPSHOT"
neha deployment verify --from "$SNAPSHOT"
```

`backup` refuses a target that is not absent or empty, and refuses two trees that contain each other. It probes each Space's lock and refuses a Deployment it can see is running. A Deployment with no Spaces cannot be detected that way, so confirm the service is stopped yourself. `--allow-running` skips `*.pid` and `*.sock` files, but it can capture an inconsistent database; use it only when you accept that.

`verify` reads the snapshot's manifest and checks every file's size and SHA-256 digest. Keep the snapshot until the new build has started once and the Deployment answers.

The snapshot covers the Deployment's home only. Copy the rest yourself:

- the service environment and Compose `.env`.
- the TLS proxy configuration and the Caddy data volume.
- the deployment KEK, when one seals the Space master keys.
- the objects in an S3-compatible File store, under the Deployment's prefix. [Storage](storage.md#backup) gives the bucket settings and restore steps.
- a PostgreSQL deployment's database. Use `pg_dump` or the provider's snapshot tool; the home snapshot does not copy PostgreSQL rows. [Storage](storage.md#backup) covers the database and the KEK together.

For a Compose Deployment, run the command on the host while the stack is stopped. [Run a Space in containers](container.md#data-and-backups) covers the data directory and the volumes.

## What the home holds

```text
NEHA_HOME/
├── host/
│   ├── host.db        Accounts, Sessions, passkeys, Authenticators, device
│   │                  logins, invitations, and the Space directory
│   ├── host.key       The pairwise subject key
│   ├── config.toml    The optional deployment File store table
│   └── operator-token The one-time setup token, until used
└── spaces/
    └── <space-id>/
        ├── db/neha.sqlite3    The Space record
        ├── secrets/master.key The Space master key, unless a KEK seals it
        ├── config.toml        The Space's limits, catalog, plugins, and storage table
        ├── workspaces/<computer-id>/<bot-folder>/  Every Bot's files
        ├── blobs/             Local File bytes and installed Plugin archives
        ├── plugins/ and plugin-data/
        ├── state/
        └── cache/, logs/, tmp/
```

Keep `host/host.key` for a Local or Standalone Deployment: each Member's Space subject derives from it, so replacing it makes existing membership stop resolving. A Cluster Deployment keeps the same 32-byte key in `NEHA_HOST_KEY`, so back up that secret. Keep every `spaces/<id>/secrets/master.key`, or the Deployment KEK that seals each key: the master key opens the sealed Provider keys, Vault values, push key, and Worker secrets. If the record holds sealed values but the matching master key or KEK is missing, the Space refuses to start and `neha deployment restore` refuses the snapshot; the database alone is not a recovery source.

The `host.db` and each Space database are the record. The `workspaces/` tree holds every Bot's files under a folder named at Bot creation (or `<bot-id>` for older Bots), and `blobs/` holds local File bytes. `cache/`, `logs/`, `tmp/`, `*.pid`, and `*.sock` are runtime output; a backup does not need them.

A Local Computer is not part of this home. On its machine, back up its pairing file, its `mcp.json` (Computer-local MCP servers, which may contain local environment secrets), and its working directory root. The CLI keeps the pairing at `~/.config/neha/computer.json` on Unix, at `$XDG_CONFIG_HOME/neha/computer.json` when that variable is set, and under `NEHA_COMPUTER_HOME` when that names the configuration directory; on Windows it is `%LOCALAPPDATA%\Neha\computer\computer.json`. `mcp.json` sits beside the pairing file in that same directory. The desktop app keeps its own pairing under its Electron user data directory, at `computer/computer.json`: `$XDG_CONFIG_HOME/Neha/computer/computer.json` or `~/.config/Neha/computer/computer.json` on Linux, `~/Library/Application Support/Neha/computer/computer.json` on macOS, and `%APPDATA%\Neha\computer\computer.json` on Windows. A new pairing defaults the Local Space's working directory root to `~/.neha/local` and any other Space's to `~/.neha/<space-slug>` (Windows `%USERPROFILE%\.neha\local` and `%USERPROFILE%\.neha\<space-slug>`); a saved pairing keeps the root it recorded, including an older `~/.neha/computer-workspaces/<slug>` or version 1 `~/.neha/workspaces` root, and the desktop app keeps an earlier application-data root. [Computers](computer.md#the-local-computers-working-directory) covers the layout.

## Version and data policy

| Component | This preview writes | Compatibility |
| --- | --- | --- |
| Host database schema | 17 | A newer Host database refuses an older build |
| Space record schema | 58 | A newer record refuses an older build |
| Client-Space Protocol | 43 | The Space serves versions 33 through 43 from a client |
| Computer channel | 27 | The Space accepts only version 27 from a Computer |

The build migrates the Host database and every Space record in one step at start. It keeps no copy of the earlier schema, and there is no downgrade command.

The Space serves its own browser client. A client whose Client-Space Protocol is outside versions 33 through 43 is refused and must load the build the Space serves, so keep the binary and its client directory from the same release. A client inside the window connects at the version it names. A desktop or Android shell loads the served client; updating the shell alone does not change the record, and updating the Space does not require reinstalling the shell.

The Space accepts only the current Computer channel version (now 27). Update the Space first, then the Local Computer daemon or the Worker image; a daemon or Worker on another channel version is refused at handshake until both sides run the same release. A Worker image must also match the Supervisor for the `auto` egress guard, so update the Space, Supervisor, and Worker images together.

### Beta previews

A Beta version is `YYYY.M.N-beta.K`. A preview update may migrate the schema in a way a later Stable cannot use, and some preview updates may require a data reset. The release notes say when a reset is needed. A backup from before the update is the only copy you can return to, so back up before every Beta update.

A Beta client does not install an update silently. It names the version and waits for your confirmation; back up before you update.

## Replace the build

With the Deployment stopped, install the new release the same way you installed the old one; [Install Neha](install.md) compares the paths.

- **Docker Compose.** Update the image tags in `deploy/.env` to the release's tags, then from `deploy/` pull the Space and Supervisor images with `docker compose pull`, pull the matching Worker image with `(set -a && . ./.env && set +a && docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-beta}")`, and start the stack. The Supervisor also pulls a missing Worker image in the background when a Hosted Computer wakes, but it reuses an existing Worker container until that container is removed. [Run a Space in containers](container.md#upgrade) covers the stop, the Worker cleanup, and the start.
- **Linux archive.** Replace the binary and the client directory, keeping the same paths the service unit names.
- **Source build.** Build the workspace and the browser client:

  ```bash
  cargo build --locked --workspace
  pnpm --dir ui install --frozen-lockfile
  pnpm --dir ui build
  ```

  Put the new `neha` where the service unit names it, and the built client where `--ui` or `NEHA_UI_DIR` points.

## Start and verify

Start the Deployment again with the same `NEHA_HOME`. A service manager already passes it, so its unit needs no change; for a start you run yourself:

```bash
NEHA_HOME=/srv/neha neha serve
```

The Space migrates the record and prints its address as before. An open client loads the new build the next time it opens. Check the Deployment:

```bash
curl --fail http://127.0.0.1:7337/healthz
```

The answer is `ok`. Sign in, then read a Chat, open a File, use a Vault entry, and open a Bot's working directory through its shell. If a Local Computer should be online, confirm its daemon connects. [Diagnostics](diagnostics.md) covers the startup lines if one of these fails.

When the record is newer than the build, the Space refuses to start and names both versions:

```text
Error: the Space cannot start

Caused by:
    0: record error: schema error: schema version 41 is newer than 40
```

Install the newer build, or restore the snapshot and run the build that wrote it.

## Upgrade a Local Computer or Worker

A Local Computer's daemon is not part of the Space's home. Replace its binary with the one from the Space's release, then start `neha computer run` again. The saved pairing stays; re-pair only if the ticket expired or the Space was restored from a snapshot. The Space accepts only the current channel version, so update the Space and the daemon to the same release before relying on the machine.

Local execution also changed in this build. A Local Computer no longer carries a host operating-system sandbox: after the owner consents, its Bots run commands and file tools natively as the machine's user, at any depth and through symlinks or junctions. A machine that has not been allowed starts at Ask once, so an upgrade never grants silent access. [Computers](computer.md#the-execution-policy) owns the policy, and [Computer](../specs/computer/README.md) owns the product boundary.

A Local Computer now has one working directory on the machine, set in **Settings → Personal Computers** or with `neha computer update <computer-id> --workspace <path>`. The per-Bot working folder and the Computer's default working folder are gone, along with `neha bot create --working-dir`, `neha bot set --working-dir` and `--clear-working-dir`, and `neha computer update --default-working-dir` and `--clear-default-working-dir`. New pairings default to `~/.neha/local` and `~/.neha/<space-slug>`, while saved pairings keep their recorded root; existing Bots keep their `<bot-id>` folders and new Bots get a readable folder locked at creation. Changing the working directory moves no files and applies to later Runs; a deleted folder is recreated, and an unreachable drive or mount point fails the Run instead of falling back. `neha chat send --cwd` still chooses a directory for one Run.

A Worker-backed Hosted Computer runs from a Worker image. Use the Worker image released for the same version as the Space and Supervisor, and let the Supervisor create fresh Workers. On a container Deployment, pull the Worker image explicitly from `deploy/` with `(set -a && . ./.env && set +a && docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-beta}")`: the Standalone Supervisor also pulls a missing image in the background on demand, but a stopped Worker container that still exists is reused instead of being re-pulled. Remove old Worker containers before starting the new Deployment, following [Run a Space in containers](container.md#clean-up-orphan-workers). A Worker the Supervisor replaces gets the new image; a stale container keeps the old one.

## Roll back with a snapshot

There is no downgrade install. To return to an earlier build, put back the snapshot that build wrote, then run that build.

Stop the Deployment and restore:

```bash
neha deployment restore --from "$SNAPSHOT" --data "$NEHA_HOME" --force
```

The target must be empty without `--force`. With `--force`, the current tree is kept beside it as `<data>.before-restore-<UTC timestamp>`, so you can move forward again. Restore validates every digest before it replaces anything.

A restore ends every Host and Space Session, Account and Space invitation, sign-in handoff, Operator token, email code, Worker token, and Local Computer pairing token. Every Local Computer must pair again. Accounts, Spaces, records, Workspaces, passwords, and passkeys remain; sign in again after it starts. [Host many Spaces on one deployment](multi-space.md#backing-up-and-restoring-a-deployment) owns the command's full behavior.

In a container Deployment, run the restore on the host while the stack is stopped, restore ownership to UID 10001 before starting, and remove the old Worker containers:

```bash
sudo chown -R 10001:10001 data
docker compose up -d
```

`docker compose up -d` starts `init`, Caddy, the Supervisor, and the Space, so the restored deployment gets its public proxy back. Start the version that wrote the snapshot, or a newer one that supports its schema.

## Return to the Stable track

Turn off the Beta preview setting in each desktop and Android shell. That stops offering Beta updates; it does not downgrade the installed version, which stays until a Stable release is available.

A Stable version in the same cycle is newer than its Beta releases: `2026.12.0` follows `2026.12.0-beta.K`. When that Stable appears, back up, install it, and the client is on the Stable track. A later Stable hotfix, such as `2026.12.1`, follows the same rule.

Never install an older Stable build over data a newer Beta wrote: the record may refuse it, and a downgrade is unsupported. If you need to leave the preview before the next Stable exists, restore a snapshot taken on the Stable track and run that Stable build. Release notes for a Beta repeat the backup command.

## What an upgrade does not do

- It makes no backup before the migration, and it does not test the snapshot for you.
- It does not downgrade the record or the build.
- It does not copy objects in an S3-compatible File store; your bucket backup does that.
- It does not update a Local Computer daemon or a Worker image; update those with the Space's release.
- It does not migrate service environment variables, Compose files, TLS certificates, or the Caddy data volume.
- It does not reset data on its own. A preview release that needs a reset says so in its release notes.
