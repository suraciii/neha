# Storage

This guide shows where a Space keeps the bytes of its Files and installed Plugins, and how to keep them in an S3-compatible bucket instead of the Space home. The record stays in the Space's database in both cases. `neha serve` prints where the Space stores its Files when it starts. See [Space](../specs/space/README.md) for the storage principles, and [Send and receive Files](files.md) for the File flow itself.

## Local storage

A Space keeps File bytes in `blobs` in its home (`$NEHA_HOME/spaces/<space_id>/`) by default. No configuration is needed.

A Space keeps one copy of each content, however many Files carry it. The bytes are named by their content, so the name does not depend on the store.

An installed Plugin is a separate named object under `plugins/<digest>.tar.gz`. Its digest names the Plugin's file map. The Space never overwrites or deletes that object, including when the Plugin is removed.

To state the default in the file, set `backend = "local"`:

```toml
[storage]
backend = "local"
```

### SQLite tuning

Every SQLite connection in a Space keeps a 16 MiB page cache (`PRAGMA cache_size = -16384`) and builds temporary sorts and grouping in memory (`PRAGMA temp_store = MEMORY`). Neha sets both on the writer and every reader; no configuration is required. This spends a bounded amount of RAM per open Space to avoid re-reading history pages and spilling small temporary tables to disk.

## Use an S3-compatible bucket

Add a `[storage]` table to `host/config.toml` (`$NEHA_HOME/host/config.toml`). The Deployment reads the file at start, so restart it after a change. A Cluster Deployment can also keep the table in its root `config.toml`.

| Key | Needed | Meaning |
| --- | --- | --- |
| `backend` | no | `local` or `s3`; defaults to `local`. |
| `bucket` | with `s3` | The bucket that holds the objects. |
| `region` | with `s3` | The region the service expects. |
| `endpoint` | with `s3` | The service address; must start with `http://` or `https://`. |
| `prefix` | no | The part of the bucket this Space uses. Defaults to the whole bucket. |
| `profile` | no | The AWS profile the credential chain reads from the shared files; environment credentials win. |
| `virtual_host` | no | `true` for virtual-hosted-style requests; defaults to `false` (path style). |
| `sse_kms_key_id` | no | The KMS key for server-side encryption; see [Encryption](#encryption). |

A `prefix` must not start with `/` or contain `..` or `\`.

An `endpoint` must start with `http://` or `https://`. Deployments resolve the endpoint from their own configuration and `NEHA_STORAGE_ENDPOINT`; the `AWS_ENDPOINT_URL` environment variable never changes it.

A key the Space does not know, a missing required key, or a value it cannot use stops the start, and the error names the key. A `local` backend accepts no S3 key.

The start also opens the store. A bucket the credentials cannot use, or credentials the service rejects, stops the Space from starting, and the error names the File store. A store that is only unreachable lets the Space start; File reads and writes then answer `unavailable`, and `neha chat files` still reads the record.

The start checks neither write permission nor the KMS key. The first upload reports either.

### AWS

This example sets a prefix and a profile:

```toml
[storage]
backend = "s3"
bucket = "acme-neha"
region = "eu-central-1"
endpoint = "https://s3.eu-central-1.amazonaws.com"
prefix = "spaces/acme"
profile = "acme-sso"
```

The `profile` line is optional.

### A self-hosted S3-compatible service

This example points at a local container:

```toml
[storage]
backend = "s3"
bucket = "neha"
region = "us-east-1"
prefix = "spaces/acme"
endpoint = "http://127.0.0.1:8333"
```

Set `region` to the value the service expects. A service that ignores the region still needs one, and `us-east-1` is a common choice.

Set `virtual_host = true` when the service requires virtual-hosted-style addressing.

## Objects in the store

A Space uses these object layouts in both a local `blobs` directory and its S3 prefix:

| Prefix | Object | Lifecycle |
| --- | --- | --- |
| `ab/<sha256>` (the first two hex digits, then the digest) | File bytes, named by their SHA-256 | One copy per content; never overwritten. |
| `plugins/<digest>.tar.gz` | An installed Plugin's archive | Never overwritten or deleted, including when the Plugin is removed. |
| `derived/vision/` | A rebuildable normalized Vision image | Rebuilt in place; may be evicted without touching the record. |
| `derived/page-preview/<requester-id>-<sha256>.png` | One requester's rendered Page preview | First writer wins; scoped to the requester and Page version content, never shared between members. |
| `derived/thumbs/<sha256>-<tier>.thumb` | A rebuildable display thumbnail for an uploaded raster image | Cached after the first view and rebuilt on demand; old thumbnails are evicted by the Space's maintenance. |
| `public-pages/<token-hash>.html` | A published public snapshot of the current Page version, named by the SHA-256 of its public token | A named object, at most 2 MiB. Enabling or saving the Page replaces it; revoking or deleting the Page removes it. |
| `public-templates/<token-hash>.json` | A published public Bot template snapshot, named by the SHA-256 of its public token | A named object, at most 2 MiB. Updating the published template replaces it; revoking or deleting removes it. |
| `bot-templates/<digest>.json` | A Bot template file, named by the SHA-256 of its bytes | One copy per content, at most 2 MiB; never overwritten. |
| `staging/stream-<id>` | A temporary S3 upload object created while streaming File bytes | Deleted on completion, failure, and cancellation; pair with a bucket lifecycle rule to expire leftovers after a hard crash. |

Public Page and Bot template snapshots are never content-addressed and never reachable through the content keys. Their raw publish tokens live only in the links and in the Space's sealed secrets (for example `page-public-link:<page>`); the record, events, logs, and command results carry only the token hash.

## Streaming uploads and downloads

Every File upload uses `POST /api/chats/<chat>/files?name=...&media_type=...` with the bytes as the request body. The Space validates the recorded media type and streams at most 100 MB through SHA-256. A Local store writes one scratch file and publishes it with a hard link; an S3 store writes an internal staging object under `staging/stream-<id>` and copies it to `ab/<sha256>` when absent. Both remove their temporary data on success, failure, and cancellation. For S3 buckets, configure a lifecycle rule that aborts incomplete multipart uploads and expires objects under `staging/` (or `<prefix>/spaces/*/staging/`) after 1 day so an abrupt process crash or pod eviction leaves no orphaned upload bytes behind. There is no browser-to-bucket presigned upload route and no bucket CORS requirement for File bytes.

`GET /api/files/<id>` always streams through the Space on Local and S3. It answers `200` with the whole File or `206` for one supported HTTP byte range, and `304` for a matching `If-None-Match`; a well-formed range outside the object answers `416` with `Content-Range: bytes */<size>`. Malformed ranges are ignored and receive the full `200` response. Downloads never redirect to a presigned object URL, so Desktop, CLI, Android, and same-origin browser fetches use the same authenticated route.

Attachments keep the validated recorded media type and use `Content-Disposition: attachment`. Inline reads (`?inline=1`) are limited to the image, audio, and PDF allowlist. Every inline status (`200`, `206`, `304`, and `416`) sends the canonical allowlisted `Content-Type`, `X-Content-Type-Options: nosniff`, and a no-script CSP. Non-PDF inline responses use `default-src 'none'; sandbox`. PDFs use `default-src 'none'; object-src 'self'; frame-ancestors 'self'; script-src 'none'` with `X-Frame-Options: SAMEORIGIN`, allowing the same-origin iframe preview without enabling scripts. HTML and SVG stay attachments.

The public Page route does not presign: `GET /p/<token>` (Standalone SingleOrigin) or `GET /p/<space_id>/<token>` (multi-Space Subdomain or Cluster) on the configured public origin validates the token, hashes it, reads `public-pages/<token-hash>.html` directly, and answers with a strong sandbox CSP (`sandbox allow-scripts`), `noindex`/`nofollow`/`noarchive`, `no-referrer`, `nosniff`, and no session. It touches neither the database nor cookies, and no other path on that origin is served (the Space API returns `404` there). The signed-in Space origin never serves `/p`.

### Public Page origin

Public links are off by default. Configure a separate origin for them:

```toml
[public_pages]
origin = "https://pages.example.com"
allow_public_page_links = true
```

or set `NEHA_PUBLIC_PAGES_ORIGIN` and `NEHA_ALLOW_PUBLIC_PAGE_LINKS` (`true`/`false`/`1`/`0`). `origin` must be an `https://` origin (an `http://` loopback origin is accepted for tests) with no path, query, fragment, or credentials. Setting an origin makes `allow_public_page_links` default to true unless the switch is set false. A Local deployment never serves public Pages even if both are set, and its exports stay offline. The public origin must differ from the Space's own public origin, the Control Plane domain, and — in a multi-Space deployment — every `<address>.<domain>` Space host, so the anonymous `/p/...` route can never share cookies with signed-in routes or the Console; startup refuses an origin that collides. The TLS proxy for the public origin must forward that Host to the deployment listener (or the Gateway in a Cluster) and must not expose Space API or session paths on it.

The print route lives on the Space's signed-in origin, not the public origin. `GET /api/pages/<id>/print` checks Page access and returns the Page HTML with the controlled print trigger under a CSP that adds `allow-modals`, so the viewer prints the whole Page without its own controls.

A Standalone SingleOrigin deployment keeps the `/p/<token>` link. A multi-Space Subdomain deployment and every Cluster deployment (including a Single-Space Cluster) use `/p/<space_id>/<token>` with the immutable Space id; the Hosting router and the Cluster Gateway resolve that id through the deployment's Space directory, so no cross-database token index is needed. In a Cluster, set `NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN` on every Gateway that may route a public Page (the Edge and any Pool Gateway), or set the shared `NEHA_PUBLIC_PAGES_ORIGIN` on every Host, Space, and Gateway process; the Gateway falls back to the shared variable when its own is unset. The proxy for the public origin must forward the Host to the deployment listener and must never expose Space API, Console, or session paths on it.

When a Space is deleted, its purge removes the whole Space prefix, including any `public-pages/` and derived objects.

## Store a whole deployment

A Multi-Space or Cluster deployment resolves one File store for every Space it hosts. Set it on the deployment rather than in one Space's `config.toml`. The deployment reads these environment variables:

| Variable | Needed | Meaning |
| --- | --- | --- |
| `NEHA_STORAGE_BUCKET` | yes | The bucket that holds the objects. |
| `NEHA_STORAGE_REGION` | yes | The region the service expects. |
| `NEHA_STORAGE_ENDPOINT` | yes | The service address; must start with `http://` or `https://`. |
| `NEHA_STORAGE_PREFIX` | no | The deployment's part of the bucket. Defaults to the whole bucket. |
| `NEHA_STORAGE_PROFILE` | no | The AWS profile the credential chain reads from the shared files. |
| `NEHA_STORAGE_VIRTUAL_HOST` | no | `1` or `true` for virtual-hosted-style requests; `0` or `false` for path style. |
| `NEHA_STORAGE_SSE_KMS_KEY_ID` | no | The KMS key for server-side encryption. |

Any `NEHA_STORAGE_*` value selects S3, so name every required value. There is no separate backend switch.

When no storage variable is set, the deployment reads a `[storage]` table from `<NEHA_HOME>/host/config.toml`. A deployment already configured for Cluster can keep the same table in `<NEHA_HOME>/config.toml`. The table takes the keys above without the `NEHA_STORAGE_` prefix and the `backend`, `bucket`, `region`, `endpoint`, `prefix`, `profile`, `virtual_host`, and `sse_kms_key_id` meaning is the same as in a Space file. The sources win in this order: environment variables, `host/config.toml`, the root `config.toml`, then the local store.

`host/config.toml` may contain only the `[storage]` and `[auth]` tables. The `[auth]` table configures external sign-in; [Host many Spaces](multi-space.md#external-sign-in) covers it. When a Multi-Space deployment uses a root `config.toml`, only its `[storage]` table selects the deployment store; each hosted Space reads its own `<NEHA_HOME>/spaces/<space-id>/config.toml` for per-Space settings such as limits, plugins, or catalog.

A single-Space deployment reads the same `NEHA_STORAGE_*` variables first, then its `<NEHA_HOME>/config.toml` `[storage]`, then the local store.

Every hosted Space writes under `<prefix>/spaces/<space-id>/`; with no prefix that is `spaces/<space-id>/`. The deployment derives the prefix, so two Spaces never share one.

Choose the prefix before the first upload. To keep the objects a Space wrote before the deployment moved to this scheme, set the deployment prefix so `<prefix>/spaces/<space-id>` equals the prefix that Space used, or copy its objects under the new keys.

The deployment checks the store before it serves. A bucket the credentials cannot use, or credentials the service rejects, stops the deployment from starting. A store that is only unreachable lets it start; File reads and writes then answer `unavailable`.

## Check the store

At start, `neha serve` prints where File bytes go. A local Space prints `Files are stored in a directory in this Space`, and an S3 Space prints the bucket, the prefix, and the endpoint.

## Change the store

A new Space needs no migration. It can use an empty prefix in a new bucket or an unused prefix in a shared bucket, and it writes its first object there.

An existing Space finds its Files only in the store it wrote them to. After `backend`, `endpoint`, `bucket`, or `prefix` changes, the Space no longer finds the bytes it recorded earlier; the record still lists those Files, but their downloads fail.

To move an existing Space to another store:

1. Stop the Space.
2. Copy every object to the new store under the same relative key, for example `ab/<sha256>`.
3. Change `config.toml`.
4. Start the Space and download several Files.
5. Delete the old store only after every File you need reads back.

For local storage the objects are the files under `<NEHA_HOME>/blobs`; for S3 they are the keys under the Space's prefix.

This includes installed Plugin archives under `plugins/` and archived Workspaces under `workspaces/`. Copy those keys with the File objects.

## Credentials

The Space reads credentials from the AWS default chain: environment variables first, then the shared AWS config and credentials files, then the role of the machine that runs the Space.

`profile` only chooses the profile the chain reads from the shared files. Credentials already in the process environment win over the profile.

The default chain reads `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` from the environment of the process that runs `neha serve`.

Do not put an access key or a secret key in `config.toml`. The Space reads no credentials from that file.

## Encryption

### Seal the Space master key

Every Space keeps its own master key. Without a KEK it lives in that Space's `secrets/master.key` with mode 0600; `NEHA_MASTER_KEY` is not read. A Standalone Space can instead seal that per-Space key in the database under a deployment key-encryption key (KEK). A Cluster Space requires this envelope.

If an older Space used `NEHA_MASTER_KEY`, write the same raw 32-byte key to that Space's `secrets/master.key` with mode 0600 before starting the unified runtime. The environment variable is ignored rather than migrated automatically.

Set one of these variables before the Space starts:

| Variable | Value |
| --- | --- |
| `NEHA_KEK` | 32 bytes as base64url without padding or as 64 hexadecimal characters. |
| `NEHA_KEK_FILE` | The path of a raw 32-byte file readable only by its owner, such as mode 0600. The path must not be a symlink. |

`NEHA_KEK` wins when both variables are set. A Local Space ignores both variables. Do not put a KEK in `config.toml`.

A Kubernetes deployment supplies `NEHA_KEK` through a Secret `envRef`. Do not use `NEHA_KEK_FILE` for a projected Secret volume, because its file paths are symlinks.

For an environment value, generate a new key and keep it in the service's Secret store:

```bash
export NEHA_KEK="$(openssl rand -hex 32)"
```

For a mounted Secret file:

```bash
umask 077
openssl rand -out /etc/neha/kek.key 32
export NEHA_KEK_FILE=/etc/neha/kek.key
```

The first KEK start seals an existing `secrets/master.key` without changing it. The file stays in place for a revert. A new Space generates its own master key. Later starts read the sealed row from `space_master_keys`; a different KEK or Space identity makes the start fail.

Back up the KEK separately from the database. A database restore needs the same KEK to open its Vault and auxiliary secrets.

### Encrypt File-store objects

Set `sse_kms_key_id` to a KMS key ARN to have the bucket encrypt each object the Space writes with that key. The Space asks for SSE-KMS on every write, and the bucket decrypts on read.

The key policy must allow the credentials the Space uses. Without `sse_kms_key_id`, the bucket applies its own default encryption.

A self-hosted service must support SSE-KMS when `sse_kms_key_id` is set. A service that rejects the headers fails the Space's writes.

## One prefix per Space

A single-Space deployment can share a bucket by giving each Space its own prefix, and two Spaces must not share one. A Multi-Space or Cluster deployment derives each hosted Space's prefix from the deployment prefix.

An empty `prefix` gives the Space the whole bucket. Use it only when the bucket belongs to one Space.

## Archive working directories

A Cluster deployment with the S3 File store can archive a Hosted Computer's
working directory and release its PVC. [Cluster operations](cluster.md#archive-silent-working-directories)
covers the archive switch, transfer Jobs, and failure handling. Each archive is
one `tar.gz` object under the Space's derived prefix:

```text
<prefix>/spaces/<space-id>/workspaces/<computer-id>/gen-<generation>-<nonce>.tar.gz
```

The generation increments for each archive of that Computer and the 12-hex-digit nonce makes every attempt's object key unique, so an orphan deletion can never remove a newer generation or a re-created Computer. The Space tracks the archive object key, SHA-256 digest, and byte size in the Space database, so back up and restore the database and object store together. Archive objects use the same bucket, region, endpoint, prefix, credentials, and SSE-KMS key as File objects. Moving the store or changing the prefix moves or invalidates archive objects with the Files. [Cluster operations](cluster.md#archive-silent-working-directories) covers idle thresholds, failure backoff, and restore retries.

Keep durable files outside cache directories. Archiving skips directories named
`.cache`, `.pnpm-store`, `__pycache__`, `.pytest_cache`, `.mypy_cache`,
`.ruff_cache`, or `.uv-cache`, and paths ending in `.npm/_cacache`, `.yarn/cache`,
`.cargo/registry/cache`, `.cargo/registry/src`, `.rustup/tmp`, or `.pip/cache`.
This applies even to checked-in caches. Other subdirectories with a regular
`CACHEDIR.TAG` file bearing the standard signature retain only the directory
and tag. A tag at the working directory root never excludes the whole volume.
Neha does not exclude `node_modules`, `target`, or `.venv` by name.

An archive attempt records its pending `object_key` (a nonce key) in the ledger
before any transfer Job starts, clearing the previous generation's SHA-256 and
byte size. Completion must match the recorded generation and key; a failed
attempt clears the key, SHA-256, and byte size. A crash therefore leaves the
exact pending key, and the sweep treats keys referenced by an `archiving`,
`archived`, or `restoring` row as live.

Grant the Space `s3:ListMultipartUploadParts` and `s3:AbortMultipartUpload`
in addition to read, write, list, and delete access under the Space prefix.
With SSE-KMS, allow `kms:GenerateDataKey` and `kms:Decrypt` for multipart
uploads. Configure a lifecycle rule to abort incomplete multipart uploads
under `workspaces/` after a day. This covers a crash before an upload ID can
be recorded or after a rollback but before the cleanup runs. Do not expire
completed archives with that rule.

The Worker compresses once and uploads 64 MiB parts using signed requests
valid for 45 minutes. Up to 1,024 parts fit in one transfer (64 GiB compressed);
longer signed URLs can reduce that limit. During an upgrade, a single PUT
keeps its 4,800,000,000-byte limit. Exceeding either limit leaves the original
working directory intact. Restore accepts gzip and Zstandard and verifies the
whole compressed stream, including any resumed download.

Kubernetes mounts the requests in a one-shot Secret. The Docker Supervisor
uses a temporary, read-only credential volume for the transfer container and
removes it afterward. Neither Supervisor needs the Space's S3 credentials.

A silent Computer releases its PVC after its archive is verified, but the
archive object stays in the bucket until the working directory returns or its Computer
goes away, so bucket storage grows with live archived Workspaces. A successful
restore deletes the obsolete object best effort after the working directory is active
again. Resetting an archived Computer deletes its ledger row, settles the reset
command, and refreshes the wakeup in one transaction; a missing command rolls
the transaction back and keeps the ledger row, and an already-settled command
is idempotent. Deleting an archived Computer clears its ledger row and deletes
the object best effort without creating a PVC. A failed archive attempt clears
its pending key and queues that key for deletion only after the ledger confirms
the rollback to `active`; the sweep decides from references otherwise. A failed
object delete is queued for retry, and the Space sweeps unreferenced objects at
startup and hourly: it lists only this Space's `workspaces/` prefix, keeps
every `object_key` referenced by an `archiving`, `archived`, or `restoring` row
(including a pending in-flight key), and deletes at most 64 canonical
`workspaces/<computer-id>/gen-<generation>-<nonce>.tar.gz` or `.tar.zst` objects per pass.
The sweep only deletes an object whose `LastModified` plus a 10-minute clock
margin is at or before the start of the ledger snapshot that decided the
reference set, so an old owner that lost its lease can never delete an object a
new owner created after that snapshot; an object without a usable
`LastModified` is skipped and a LIST failure skips the whole round. Space
Purge still removes the whole Space prefix.

In-flight archive or restore transfers keep a 60-second resume deadline even if archiving is later disabled (`NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS=0` or `NEHA_WORKER_ALWAYS_ON=1`), so an in-progress transfer is never abandoned. Idle archive deadlines are refreshed automatically whenever a Space opens with archiving enabled.

Bucket versioning keeps deleted objects as noncurrent versions until a
lifecycle rule expires them, so account for those copies when sizing the
bucket. Configure a cold-storage transition for
`<prefix>/spaces/*/workspaces/` if archived bytes should cost less; do not add
an expiration rule that removes a current `gen-<generation>-<nonce>.tar.gz` while its
archive row is live. Keep Object Versioning and expire noncurrent versions as
[Delete a Space](#delete-a-space) describes.

## Delete a Space

An active Space never deletes its File or Plugin objects, including when a Plugin is removed. It deletes an archive object after a successful restore, after a failed archive attempt, or when the archived Computer is reset or deleted, with failed deletes retried and swept as unreferenced objects. A Deleted Space keeps its File bytes through the seven-day retention, when the deployment's purge removes them:

1. The deployment stops the Space's Workers and removes the record that lets it open or be restored.
2. It deletes every object under the Space's derived prefix: `<prefix>/spaces/<space-id>/`, or `spaces/<space-id>/` with no deployment prefix, including working directory archives under `workspaces/`.
3. It removes the Space home and the Hosting row that lists and reserves the Space.

A File store that is temporarily unreachable keeps the Hosting row, and the next maintenance round retries the whole purge. Repeating a purge is idempotent.

The deployment credentials need to list and delete objects under every derived prefix (`s3:ListBucket` and `s3:DeleteObject`, or the service's equivalent). A permanent permission failure keeps the row and retries every maintenance round until an Operator fixes it.

Turn on Object Versioning for the bucket and add a lifecycle rule that expires noncurrent versions. A delete removes the current object; the versioned copies remain until the lifecycle rule expires them. The bucket backup or snapshot is the recovery path after a purge.

## Use PostgreSQL

Build the server with the optional `postgres` feature:

```bash
cargo build --locked -p neha-app --features postgres
```

Set `NEHA_DATABASE_URL` to a `postgres://` or `postgresql://` URL. SQLite is reserved for Local (single-machine) mode: a Local deployment refuses PostgreSQL, while both Standalone and Cluster deployments require PostgreSQL and refuse SQLite. A Cluster deployment also refuses a local File store.

Startup validates the deployment matrix before it binds a listener or opens a database. Schema initialization and grants run only after that validation succeeds.

A Cluster deployment requires a valid KEK before it starts; see [Seal the Space master key](#seal-the-space-master-key).

```bash
NEHA_DATABASE_URL=postgres://neha:secret@db.example.com/neha \
NEHA_DEPLOYMENT_MODE=standalone \
NEHA_HOME=/var/lib/neha \
neha serve
```

The first start creates the full PostgreSQL baseline schema. It does not replay SQLite migrations. Every Space table carries `space_id`; Hosting tables use a `host_` prefix when they share the database.

Use a dedicated runtime role with only `SELECT`, `INSERT`, `UPDATE`, and `DELETE` on the Neha schema. Run schema creation and upgrades as a separate owner role through `NEHA_PG_INIT_DATABASE_URL`; set `NEHA_PG_RUNTIME_ROLE` to the runtime role name so initialization grants the required privileges. The service refuses a superuser, a role with `BYPASSRLS`, or a role that owns Neha tables. It also refuses a Host or Space baseline newer than this build before it serves or runs maintenance. Neha forces row-level security on every Space table, and every query also carries an explicit `space_id` predicate. An insert whose explicit `space_id` differs from the transaction scope is rejected.

### PostgreSQL extensions and indexes

Fresh Space schemas and `neha deployment migrate-schema --expand` install the `pg_trgm` and `btree_gin` extensions and the three trigram GIN search indexes on Message text, File names, and Conversation-scoped File names when the schema owner may create extensions. If the managed PostgreSQL service forbids `CREATE EXTENSION` for that role, install both extensions once as a database superuser before expanding:

```sql
CREATE EXTENSION IF NOT EXISTS pg_trgm SCHEMA public;
CREATE EXTENSION IF NOT EXISTS btree_gin SCHEMA public;
```

Then rerun `neha deployment migrate-schema --expand`. When the extensions are unavailable or cannot be created, Neha logs one warning and skips the three trigram indexes; search returns the same results without the index acceleration, and the next expand installs them once the extensions exist.

For a PostgreSQL rolling upgrade, run `neha deployment migrate-schema --expand` before starting the new build. This installs the Space lookup indexes and the `memory_tombstones` table while the previous release can still serve requests. When the previous writers have drained, `--contract` reconciles Memory deletions from retained events before switching reads to the new table. A Local SQLite Space upgrades in place when the new build opens it; an older local build refuses the upgraded file as too new.

The DBA must also pre-create the `neha_migrate_reader` role before the first schema initialization. Use `deploy/k8s/catalog-reader.sql` as the SQL source. The role is `LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE`; it owns no Neha table and receives only schema `USAGE` and `SELECT` on the Space catalog tables. Neha adds a permissive `SELECT` policy for this role on those tables. Direct runtime queries still see zero rows without a Space scope. `migrate-db` connects through `NEHA_PG_CATALOG_DATABASE_URL` to enumerate target Space ids, including ids absent from the source.

### Gateway routing role

A Cluster Gateway uses a separate PostgreSQL role. Create it before schema initialization with a unique password:

```sql
CREATE ROLE neha_gateway LOGIN PASSWORD 'replace-with-a-secret';
```

Set `NEHA_PG_GATEWAY_ROLE` if the role has another name. The default is `neha_gateway`. Initialization grants that role `SELECT` only on `cluster_nodes`, `host_spaces`, and `space_leases`, and adds a `SELECT`-only row-level policy for `space_leases`. The role receives no privilege on `events` or any other Space table. The Gateway refuses a superuser, a role with `BYPASSRLS`, or a role that can read other Neha tables.

Point the Gateway's `NEHA_DATABASE_URL` at this role. Keep the Space and Host runtime URL unchanged. Re-run schema initialization with `NEHA_PG_INIT_DATABASE_URL` after creating the routing role so the grants and policy exist before the Gateway starts.

One process shares one business pool per database URL. `NEHA_PG_MAX_CONNECTIONS` sets the business pool size, must be at least 2, and defaults to 10. Each Space has a separate concurrency semaphore whose default permit count is `(max / 2).max(1)` for the configured business pool size `max` — at least 1 and at most `max - 1` — leaving business headroom for other Spaces and bookkeeping. `NEHA_PG_SPACE_MAX_CONCURRENCY` may override that count explicitly; the override is parsed leniently (a trimmed positive integer; missing, zero, or invalid values keep the default) and clamped to `1..=max.saturating_sub(1).max(1)`. Lease heartbeats and Hosting maintenance locks use a separate two-connection control pool, so business and Hosting queries cannot consume their connections. A Space takes a PostgreSQL lease before it reads the record; a second writer is refused until the lease is released or its 15-second heartbeat expires. Heartbeats run every 3 seconds.

The pool disables named prepared statements by default for PgBouncer transaction pooling: `NEHA_PG_STATEMENT_CACHE` defaults to `0` and should stay there behind a transaction-pooling PgBouncer. On a direct PostgreSQL connection only, you may set it explicitly (for example `NEHA_PG_STATEMENT_CACHE=128`) to enable the client-side statement cache. Runtime pools use transaction-scoped advisory locks (`pg_advisory_xact_lock`) to stay compatible with PgBouncer transaction pooling; `neha deployment migrate-schema` runs on a direct owner connection and acquires session-scoped advisory lock `734_220_002` to serialize mixed transactional DDL and `CREATE INDEX CONCURRENTLY`.

### Run the PostgreSQL tests

Set `NEHA_TEST_DATABASE_URL` to a PostgreSQL 17 database. Without it, the PostgreSQL tests print a skip reason. The tests create isolated schemas and use a restricted runtime role.

```bash
export NEHA_TEST_DATABASE_URL=postgres://postgres:neha@127.0.0.1:54322/postgres
cargo test --locked -p neha-space --all-features store_contract::postgres
```

For a transaction-pooling PgBouncer endpoint, also set `NEHA_TEST_DATABASE_SHARED_SCHEMA=1` and run with `--test-threads=1`. Shared-schema clients send `search_path=neha_contract,public` as a startup option and keep Hosting rows separate. Point PgBouncer at a test database with the same default `search_path`, and restart the pooler after that setting changes.

## Migrate from SQLite to PostgreSQL

`neha deployment migrate-db` copies a stopped SQLite Home or multi-Space deployment into PostgreSQL. It does not replace a backup. Keep a verified `neha deployment backup` and the original KEK before you start.

The command moves database records only. Keep the Space home, `config.toml`, File-store objects, Hosted Computer Workspaces, and `host/host.key` or `NEHA_HOST_KEY`. A Local Computer keeps its own pairing and Bot directories on its machine.

### Prepare the target

Build the server with PostgreSQL support:

```bash
cargo build --locked -p neha-app --features postgres
```

Create a schema owner and a restricted runtime role. The owner creates the baseline schema and grants privileges. The runtime role must not be a superuser, have `BYPASSRLS`, or own Neha tables.

Set these variables for the migration:

| Variable | Meaning |
| --- | --- |
| `NEHA_PG_INIT_DATABASE_URL` | PostgreSQL URL for the schema owner. |
| `NEHA_DATABASE_URL` | PostgreSQL URL for the restricted runtime role. |
| `NEHA_PG_CATALOG_DATABASE_URL` | PostgreSQL URL for the read-only `neha_migrate_reader` role. |
| `NEHA_PG_RUNTIME_ROLE` | Name of the runtime role. |
| `NEHA_KEK` or `NEHA_KEK_FILE` | Target deployment KEK, when the target uses one. |
| `NEHA_SOURCE_KEK` or `NEHA_SOURCE_KEK_FILE` | Source envelope KEK when it differs from the target KEK. |
| `NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS` | Days before a silent Hosted Computer's working directory is archived; default `0` disables archiving (`0` through `3650` accepted). |
| `NEHA_WORKER_ALWAYS_ON` | Set to `1` to keep Workers running and disable idle archiving (in-flight archive or restore transfers still resume cleanly). |

`NEHA_SOURCE_KEK` defaults to `NEHA_KEK`. Set only the source override when you rotate the KEK. Do not put either key on the command line.

### Run the migration

1. Stop the Space or the complete multi-Space deployment.
2. Verify a backup while the source is stopped.
3. If the SQLite database is older than this build, open it once with this build while it is stopped, then stop it again. `migrate-db` does not run historical SQLite migrations.
4. Run a dry run:

   ```bash
   NEHA_PG_INIT_DATABASE_URL=postgres://owner:secret@db/neha \
   NEHA_DATABASE_URL=postgres://runtime:secret@db/neha \
   NEHA_PG_RUNTIME_ROLE=neha_runtime \
   neha deployment migrate-db --data /var/lib/neha --dry-run
   ```

5. Run the migration without `--dry-run`.
6. Read the report. It lists every table's source and target row counts, each Space's `max(seq)`, and sorted SHA-256 verification across canonical tables and `events` (or full replay comparison when an uncertified source rebuilds projections). A nonzero exit status means that the migration or verification failed.
7. Start the Space with the same `NEHA_HOME`, the target `NEHA_DATABASE_URL`, and the same File-store configuration. Sign in and read historical Chats, Files, Vault entries, and auxiliary secrets before you retire the SQLite source.

A single Space uses its Home directly. A multi-Space deployment uses the Hosting root: the command migrates `host/host.db` and every `spaces/<id>/db/neha.sqlite3`. The Host and each Space commit independently. If a later Space fails, earlier transactions remain complete; fix the cause and rerun with `--resume`.

For a single Space, the command also records the migrated Space identity in `state/postgres-space-id` so the first PostgreSQL start reuses it instead of generating a new one.

`neha deployment migrate-db` copies each Space's database records directly into the target PostgreSQL database, verifies sorted SHA-256 checksums across the copied tables, and rebuilds background wakeup schedules for Automations, pending expiries, and working directory archiving.

The target must be empty on the first run. `--resume` clears and recopies migrated Spaces and Host records cleanly, and refuses a target that has already served live traffic. Do not start the target deployment until every Space has migrated.

### Master keys

The command never generates a replacement master key and never writes plaintext to PostgreSQL. It preserves the source Space identity, so the existing Vault and auxiliary-secret associated data stays valid.

| Source | Target | Result |
| --- | --- | --- |
| File key | KEK | Seal the unchanged master key under the target KEK. |
| KEK envelope | Same KEK | Copy the sealed row after opening it to verify the key. |
| KEK envelope | Different KEK | Open with the source KEK and seal the same master key with the same AAD under the target KEK. |
| KEK envelope | No KEK | Open with the source KEK and write the unchanged key to `secrets/master.key` with mode 0600. |
| File key | No KEK | Keep the per-Space `secrets/master.key` with mode 0600. |

Each Space keeps its own key; no Deployment-wide master key exists. Back up the target KEK separately from PostgreSQL.

Migration tightens an existing `secrets/master.key` to mode 0600. A dry run leaves its permissions unchanged.

### Verify or roll back

After migration, rerun the same command with `--dry-run`. It compares the existing PostgreSQL target with the stopped SQLite source and exits nonzero on a missing row, sequence mismatch, or projection difference. A dry run writes no database rows or key files. It holds the same source Home locks as a migration, so `space.lock` is created when absent.

To roll back an earlier SQLite home, stop the PostgreSQL Space and restore the pre-migration backup on a build or Local deployment that reads SQLite. Keep the PostgreSQL backup until the rollback is no longer needed.

## Backup

A complete backup of a SQLite Space has two parts: the Space home and the objects in the File store. The Space home holds the record, the database's KEK-sealed master key when configured, encrypted Vault values, push subscriptions, sealed Provider, MCP, VAPID, and Worker secrets, and a working directory for each Hosted Computer; with local storage it also holds `blobs`, including installed Plugin archives.

A PostgreSQL Space keeps its record and sealed database state in PostgreSQL. Back up the database with a native consistent snapshot, and copy the File store objects. The Space home holds `config.toml` and any local working directory or scratch data that the deployment uses. A KEK Space reads its master key from `space_master_keys`; a Space migrated from a file key can still have `secrets/master.key` for revert.

With S3 File storage, archived working directory objects under `workspaces/` are part of the same Space prefix and belong in the File-store backup. A worker-backed Hosted Computer in a Cluster deployment keeps its live working directory on its own PVC; [Archive working directories](#archive-working-directories) covers the object-store copy.

Use `pg_dump` for a logical backup or the provider's native snapshot tool for a consistent physical backup. Include the deployment key-encryption key for every KEK-enabled Space, including Standalone. Without it, the restored Vault and auxiliary-secret ciphertext cannot be opened.

A Hosted Computer keeps its working directory at `workspaces/<computer-id>` in the Space home. Every Bot assigned to the Computer works in its own folder inside that root, `workspaces/<computer-id>/<bot-folder>`, and a shared Computer keeps a `shared/` folder beside them. One backup copies the root and with it every Bot's files.

A Local Computer is not part of a Space backup. Its pairing in `~/.config/neha/computer.json` and its Bots' folders under each Space's working directory (`~/.neha/local` or `~/.neha/<space-slug>`, or `%USERPROFILE%\.neha\…` on Windows) sit on the machine, so back them up there.

| Store | What to copy |
| --- | --- |
| Local | The whole Space home. |
| S3 | The Space home and the objects under the Space's prefix. |
| PostgreSQL | A consistent PostgreSQL database snapshot, the Space home, and the objects under the Space's prefix when the File store is S3. |

The `neha_record_bytes` metric reports the whole PostgreSQL database size, not one Space's share.

With local storage the objects are inside the home, so one copy covers both parts.

For a whole deployment, use `neha deployment backup` and `neha deployment restore`; see [multi-space.md](multi-space.md#backing-up-and-restoring-a-deployment).

Copy the Space home while the Space is stopped, so the record and the objects agree.

The Space never overwrites content-addressed File or installed Plugin objects. It deletes an archived working directory object after a successful restore or failed archive generation, when its Computer is reset or deleted, and every object under a Space prefix when the Space is purged. Rebuildable derived objects and published public snapshots may be replaced in place or evicted; old thumbnails are pruned by the Space's maintenance, and a later backup copies their current bytes.

Never delete an object from the prefix by hand. The Space reads each recorded File, each installed Plugin, and each live working directory archive from it.

To restore, put the Space home and the objects back, then start the Space with the same `config.toml`.

The master key must be the one the old Space used. Without a KEK, the Space reads its own `secrets/master.key` file, which comes back with its home. With a KEK, set the same `NEHA_KEK` or mount the same `NEHA_KEK_FILE`; the restored `space_master_keys` row supplies the per-Space master key. `NEHA_MASTER_KEY` is not read.

The database contains Vault and auxiliary-secret ciphertext, not plaintext. A database copy without the matching master key cannot decrypt those values, even though its entries and metadata still replay.

An S3 restore also needs read access to the bucket, and permission to decrypt with the KMS key when `sse_kms_key_id` is set.

## Plugin archives

An install writes the verified Plugin archive to `plugins/<digest>.tar.gz` before it records the installation. A detail page reads that object and checks the Plugin digest. The Space creates no `<home>/plugins/<name>@<digest>/` directory for a new install.

Neha refuses a compressed Plugin archive larger than 64 MiB before it reads the object whole.

The Space no longer extracts a Plugin archive to launch a `stdio` server; the archive stays in the File store for detail reads. A `stdio` entry in a new package is skipped with the fixed migration guidance instead of being installed. [MCP](mcp.md#plugin-servers) covers the guidance and historical rows.

A record without its objects loses the bytes of every File. Objects without the record lose the File names. Restore both.

## Event retention and command receipt TTL

Each live Space runs bounded background maintenance so event logs and command receipts do not grow without limit:

- **Event retention (`NEHA_EVENT_RETENTION_DAYS`)**: defaults to `7` days (valid range `0` through `3650`; set `0` to disable pruning). When enabled, Neha retains both the configured window and at least the latest `20,000` events, pruning older records in bounded batches. Reconnecting clients whose cursor has been pruned resync automatically from a fresh snapshot.
- **Command receipt TTL (7 days)**: settled idempotency receipts older than 7 days are pruned in bounded batches while active Runs and in-flight claims are always preserved.

When a User removes a Memory, the Space keeps its text separately so compaction can avoid recreating it after event retention runs. Adding the same text again in that scope clears the deletion. Group and Board deletions apply across members; private deletions stay separate. On upgrade, Neha cannot recover a removed entry whose original text was already pruned from the old record.

## Verify database integrity offline

To check database continuity and integrity offline without modifying any data:

```bash
# Single SQLite Home or Hosting root
neha deployment db verify --data /path/to/home

# PostgreSQL deployment (all Spaces in host_spaces, or one Space)
NEHA_DATABASE_URL=postgres://... neha deployment db verify
NEHA_DATABASE_URL=postgres://... neha deployment db verify --space <space-id> --json
```

## Run the S3 tests locally

The `neha-blob`, `neha-space`, and `neha-deployment` tests include S3 tests that run against a local SeaweedFS container. Set `NEHA_TEST_S3=1` to switch them on; with the variable unset, they skip.

These variables point the tests at the container:

| Variable | Meaning |
| --- | --- |
| `NEHA_TEST_S3` | Set to `1` to switch the S3 tests on; unset, they skip. |
| `NEHA_TEST_S3_ENDPOINT` | The service address, for example `http://127.0.0.1:8333`. |
| `NEHA_TEST_S3_BUCKET` | The bucket that holds the test objects. |
| `NEHA_TEST_S3_REGION` | The region the service expects; defaults to `us-east-1`. |
| `AWS_ACCESS_KEY_ID` | An access key for the default credential chain. |
| `AWS_SECRET_ACCESS_KEY` | The secret key for that access key. |

The last two variables feed the default credential chain that signs each request. SeaweedFS does not check the signature, but the client still signs every request.

On a real bucket, these are the real access keys. The tests read the two variables, and a Space can also take its credentials from a `profile` or the machine's role.

Start the store, set the variables, and run the tests:

```bash
eng/s3.sh up
export NEHA_TEST_S3=1
export NEHA_TEST_S3_ENDPOINT=http://127.0.0.1:8333
export NEHA_TEST_S3_BUCKET=neha
export NEHA_TEST_S3_REGION=us-east-1
export AWS_ACCESS_KEY_ID=neha
export AWS_SECRET_ACCESS_KEY=neha-secret
just test-s3
```

`just test-s3` runs the `neha-blob`, `neha-space`, `neha-host`, and `neha-deployment` test suites with these variables set, so the S3 tests run too. `eng/s3.sh down` removes the store, and `eng/s3.sh logs` prints its output.
