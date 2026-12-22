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
| `public-pages/<token-hash>.html` | A published public snapshot of the current Page version, named by the SHA-256 of its public token | A named object, at most 2 MiB. Enabling or saving the Page replaces it; revoking or deleting the Page removes it. |
| `public-templates/<token-hash>.json` | A published public snapshot of one Bot template, named by the SHA-256 of its public token | A named object, at most 2 MiB. Publishing or updating replaces it; revoking or deleting the Bot removes it. |

A public snapshot is never content-addressed and never reachable through the content keys. A public Page's raw token lives only in the link and in the Space's sealed secret (`page-public-link:<page>`), and a public Bot template link stores its raw token in the sealed secret `bot-template-public-link:<bot>`. The record, events, logs, and stored command results carry only the token hash; the owner reads the link itself back on request.

## Streaming uploads and downloads

Every File upload uses `POST /api/chats/<chat>/files?name=...&media_type=...` with the bytes as the request body. The Space validates the recorded media type and streams at most 32 MiB through SHA-256. A Local store writes one scratch file and publishes it with a hard link; an S3 store writes an internal staging object and conditionally copies it to `ab/<sha256>`. Both remove their temporary data on success, failure, and cancellation. There is no browser-to-bucket presigned upload route and no bucket CORS requirement for File bytes.

`GET /api/files/<id>` always streams through the Space on Local and S3. It answers `200` with the whole File or `206` for one supported HTTP byte range, and `304` for a matching `If-None-Match`; a well-formed range outside the object answers `416` with `Content-Range: bytes */<size>`. Malformed ranges are ignored and receive the full `200` response. Downloads never redirect to a presigned object URL, so Desktop, CLI, Android, and same-origin browser fetches use the same authenticated route.

Attachments keep the validated recorded media type and use `Content-Disposition: attachment`. Inline reads (`?inline=1`) are limited to the image, audio, and PDF allowlist. Every inline status (`200`, `206`, `304`, and `416`) sends the canonical allowlisted `Content-Type`, `X-Content-Type-Options: nosniff`, and a no-script CSP. Non-PDF inline responses use `default-src 'none'; sandbox`. PDFs use `default-src 'none'; object-src 'self'; frame-ancestors 'self'; script-src 'none'` with `X-Frame-Options: SAMEORIGIN`, allowing the same-origin iframe preview without enabling scripts. HTML and SVG stay attachments.

The public Page route does not presign: `GET /p/<token>` (Standalone SingleOrigin) or `GET /p/<space_id>/<token>` (multi-Space Subdomain or Cluster) on the configured public origin validates the token, hashes it, reads `public-pages/<token-hash>.html` directly, and answers with a strong sandbox CSP (`sandbox allow-scripts`), `noindex`/`nofollow`/`noarchive`, `no-referrer`, `nosniff`, and no session. It touches neither the database nor cookies, and the public origin serves no other path than public snapshot routes (the Space API returns `404` there). The signed-in Space origin never serves `/p`.

The public Bot template route follows the same rules under `/t/<token>` or `/t/<space_id>/<token>`, with `/download` for the `.neha-bot` file: it reads `public-templates/<token-hash>.json` directly without a session, cookie, or database query, and answers a read-only HTML preview or the stored bytes under a strict CSP with no `Set-Cookie`.

### Public Page origin

Public links are off by default. Configure a separate origin for them:

```toml
[public_pages]
origin = "https://pages.example.com"
allow_public_page_links = true
```

or set `NEHA_PUBLIC_PAGES_ORIGIN` and `NEHA_ALLOW_PUBLIC_PAGE_LINKS` (`true`/`false`/`1`/`0`). `origin` must be an `https://` origin (an `http://` loopback origin is accepted for tests) with no path, query, fragment, or credentials. Setting an origin makes `allow_public_page_links` default to true unless the switch is set false. A Local deployment never serves public Pages or public Bot template links even if both are set, and its exports stay offline. The public origin must differ from the Space's own public origin, the deployment root domain, and — in a multi-Space deployment — every `<address>.<domain>` Space host, so the anonymous `/p/...` and `/t/...` routes can never share cookies with signed-in routes or the Console; startup refuses an origin that collides. The TLS proxy for the public origin must forward that Host to the deployment listener (or the Gateway in a Cluster) and must not expose Space API or session paths on it.

The print route lives on the Space's signed-in origin, not the public origin. `GET /api/pages/<id>/print` checks Page access and returns the Page HTML with the controlled print trigger under a CSP that adds `allow-modals`, so the viewer prints the whole Page without its own controls.

A Standalone SingleOrigin deployment keeps the `/p/<token>` link. A multi-Space Subdomain deployment and every Cluster deployment (including a Single-Space Cluster) use `/p/<space_id>/<token>` with the immutable Space id; a public Bot template link uses the same shape under `/t/<token>` or `/t/<space_id>/<token>`. The Hosting router and the Cluster Gateway resolve that id through the existing `host_spaces` directory, so no cross-database token index is needed. In a Cluster, set `NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN` on every Gateway that may route a public Page or Bot template link (the Edge and any Pool Gateway), or set the shared `NEHA_PUBLIC_PAGES_ORIGIN` on every Host, Space, and Gateway process; the Gateway falls back to the shared variable when its own is unset. The proxy for the public origin must forward the Host to the deployment listener and must never expose Space API, Console, or session paths on it.

When a Space is deleted, its purge removes the whole Space prefix, including any `public-pages/`, `public-templates/`, and derived objects.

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

The generation increments for each archive of that Computer and the 12-hex-digit nonce (the random trailing bits of a fresh UUIDv7) makes every attempt's object key unique, so an orphan deletion can never remove a newer generation or a re-created Computer that happens to reuse a generation number. The Space records
the object key, SHA-256, and byte size in `computer_workspace_archives` in the
Space database, so back up and restore the database and object store together.
Archive objects use the same bucket, region, endpoint, prefix, credentials,
and SSE-KMS key as File objects. Moving the store or changing the prefix moves
or invalidates archive objects with the Files. The ledger's `last_awake_at`
and `unassigned_since` drive archive eligibility; [Cluster operations](cluster.md#archive-silent-working-directories)
covers stop handling, failure backoff, and restore retries.

An archive attempt records its pending `object_key` (a nonce key) in the ledger
before any transfer Job starts, clearing the previous generation's SHA-256 and
byte size. Completion must match the recorded generation and key; a failed
attempt clears the key, SHA-256, and byte size. A crash therefore leaves the
exact pending key, and the sweep treats keys referenced by an `archiving`,
`archived`, or `restoring` row as live.

The Space uploads and downloads each archive through a presigned request for
that one object, valid for 45 minutes. The upload request carries the signed
`x-amz-server-side-encryption*` headers when `sse_kms_key_id` is configured, so
the bucket applies the same SSE-KMS encryption as it does to File objects; the
download request needs no SSE-KMS header. The Space credentials need read,
write, list, and delete access under the Space prefix, plus the KMS key
permissions when SSE-KMS is enabled (`kms:GenerateDataKey` and the key
policy's encryption actions such as `kms:Encrypt` for uploads, `kms:Decrypt`
for downloads and HEAD checks). The pre-signed URL and headers reach the
transfer Job only through a one-shot Kubernetes Secret; they are never written
to a PVC annotation, Pod argument, log, or the Space database.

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
`workspaces/<computer-id>/gen-<generation>-<nonce>.tar.gz` objects per pass.
The sweep only deletes an object whose `LastModified` plus a 10-minute clock
margin is at or before the start of the ledger snapshot that decided the
reference set, so an old owner that lost its lease can never delete an object a
new owner created after that snapshot; an object without a usable
`LastModified` is skipped and a LIST failure skips the whole round. Space
Purge still removes the whole Space prefix.

The archive ledger joins `space_next_wakeups`: an `archiving` or `restoring`
row keeps a 60-second resume deadline even while archiving is disabled
(`NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS=0` or `NEHA_WORKER_ALWAYS_ON=1`), so an
in-flight transfer is never abandoned; an `active` row contributes a deadline
only while archiving is enabled, and an `archived` row contributes nothing.
When the store opens with archiving enabled, the Space refreshes the ledger
deadline, restoring an active deadline left unwritten by a migration into a
target older than schema 45 or a disabled period; in-flight resume deadlines
are maintained by every ledger mutation, Space passivation and projection
rebuild even while archiving is disabled.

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
./target/debug/neha serve
```

The first start creates the full PostgreSQL baseline schema. It does not replay SQLite migrations. Every Space table carries `space_id`; Hosting tables use a `host_` prefix when they share the database.

Use a dedicated runtime role with only `SELECT`, `INSERT`, `UPDATE`, and `DELETE` on the Neha schema. Run schema creation and upgrades as a separate owner role through `NEHA_PG_INIT_DATABASE_URL`; set `NEHA_PG_RUNTIME_ROLE` to the runtime role name so initialization grants the required privileges. The service refuses a superuser, a role with `BYPASSRLS`, or a role that owns Neha tables. It also refuses a Host or Space baseline newer than this build before it serves or runs maintenance. Neha forces row-level security on every Space table, and every query also carries an explicit `space_id` predicate. An insert whose explicit `space_id` differs from the transaction scope is rejected.

The DBA must also pre-create the `neha_migrate_reader` role before the first schema initialization. Use `deploy/k8s/catalog-reader.sql` as the SQL source. The role is `LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE`; it owns no Neha table and receives only schema `USAGE` and `SELECT` on the Space catalog tables. Neha adds a permissive `SELECT` policy for this role on those tables. Direct runtime queries still see zero rows without a Space scope. `migrate-db` connects through `NEHA_PG_CATALOG_DATABASE_URL` to enumerate target Space ids, including ids absent from the source.

### Gateway routing role

A Cluster Gateway uses a separate PostgreSQL role. Create it before schema initialization with a unique password:

```sql
CREATE ROLE neha_gateway LOGIN PASSWORD 'replace-with-a-secret';
```

Set `NEHA_PG_GATEWAY_ROLE` if the role has another name. The default is `neha_gateway`. Initialization grants that role `SELECT` only on `cluster_nodes`, `host_spaces`, and `space_leases`, and adds a `SELECT`-only row-level policy for `space_leases`. The role receives no privilege on `events` or any other Space table. The Gateway refuses a superuser, a role with `BYPASSRLS`, or a role that can read other Neha tables.

Point the Gateway's `NEHA_DATABASE_URL` at this role. Keep the Space and Host runtime URL unchanged. Re-run schema initialization with `NEHA_PG_INIT_DATABASE_URL` after creating the routing role so the grants and policy exist before the Gateway starts.

One process shares one business pool per database URL. `NEHA_PG_MAX_CONNECTIONS` sets the business pool size, must be at least 2, and defaults to 10. Each Space has a separate concurrency semaphore whose default permit count is `(max / 2).max(1)` for the configured business pool size `max` — at least 1 and at most `max - 1` — leaving business headroom for other Spaces and bookkeeping. `NEHA_PG_SPACE_MAX_CONCURRENCY` may override that count explicitly; the override is parsed leniently (a trimmed positive integer; missing, zero, or invalid values keep the default) and clamped to `1..=max.saturating_sub(1).max(1)`. Lease heartbeats and Hosting maintenance locks use a separate two-connection control pool, so business and Hosting queries cannot consume their connections. A Space takes a PostgreSQL lease before it reads the record; a second writer is refused until the lease is released or its 15-second heartbeat expires. Heartbeats run every 3 seconds.

The pool disables named prepared statements by default for PgBouncer transaction pooling. `NEHA_PG_STATEMENT_CACHE` can raise the cache for a direct PostgreSQL connection. Runtime pools use transaction-scoped advisory locks (`pg_advisory_xact_lock`) to stay compatible with PgBouncer transaction pooling; `neha migrate-schema` runs on a direct owner connection and acquires session-scoped advisory lock `734_220_002` to serialize mixed transactional DDL and `CREATE INDEX CONCURRENTLY`.

### Run the PostgreSQL tests

Set `NEHA_TEST_DATABASE_URL` to a PostgreSQL 17 database. Without it, the PostgreSQL tests print a skip reason. The tests create isolated schemas and use a restricted runtime role.

```bash
export NEHA_TEST_DATABASE_URL=postgres://postgres:neha@127.0.0.1:54322/postgres
cargo test --locked -p neha-space --all-features store_contract::postgres
```

For a transaction-pooling PgBouncer endpoint, also set `NEHA_TEST_DATABASE_SHARED_SCHEMA=1` and run with `--test-threads=1`. Shared-schema clients send `search_path=neha_contract,public` as a startup option and keep Hosting rows separate. Point PgBouncer at a test database with the same default `search_path`, and restart the pooler after that setting changes.

## Migrate from SQLite to PostgreSQL

`neha migrate-db` copies a stopped SQLite Home or multi-Space deployment into PostgreSQL. It does not replace a backup. Keep a verified `neha deployment backup` and the original KEK before you start.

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
| `NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` | Days before a silent Hosted Computer's working directory is archived; default `0` disables archiving, and `0` through `3650` is accepted. `migrate-db` reads it to include active archive deadlines in `space_next_wakeups` for a target at the fixed Space schema 45 baseline (`min_reader_version >= 45`; both `58/58` and expanded `57/57` targets already qualify). |
| `NEHA_WORKER_ALWAYS_ON` | `1` disables new archive candidates for the migration too: active rows get no wakeup, but in-flight `archiving`/`restoring` rows keep their 60-second resume deadline. |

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
   ./target/debug/neha migrate-db --data /var/lib/neha --dry-run
   ```

5. Run the migration without `--dry-run`.
6. Read the report. It lists every table's source and target row counts, each Space's `max(seq)`, and sorted SHA-256 verification across canonical tables and `events` (or full replay comparison when an uncertified source rebuilds projections). A nonzero exit status means that the migration or verification failed.
7. Start the Space with the same `NEHA_HOME`, the target `NEHA_DATABASE_URL`, and the same File-store configuration. Sign in and read historical Chats, Files, Vault entries, and auxiliary secrets before you retire the SQLite source.

A single Space uses its Home directly. A multi-Space deployment uses the Hosting root: the command migrates `host/host.db` and every `spaces/<id>/db/neha.sqlite3`. The Host and each Space commit independently. If a later Space fails, earlier transactions remain complete; fix the cause and rerun with `--resume`.

For a single Space, the command also writes the source `meta.space_scope` to `state/postgres-space-id`. The first PostgreSQL start then reuses the migrated identity instead of generating a different one.

`neha migrate-db` accepts a stopped SQLite Space source at schema 57 or 58 on a PostgreSQL Space `58/58` or expanded `57/57` target (and a SQLite Host source at schema 15, 16, or 17 on a Host `17/17` target, or expanded `16/16` / `15/15` when no confirmed Host Authenticator is present). Certified schema 57 and 58 sources — including pruned Spaces (`meta.floor_seq > 0`) — copy rows directly without full genesis replay, verify sorted SHA-256 checksums across canonical tables and `events`, and rebuild `space_next_wakeups` through bounded wakeup hydration from Automations, queued Automation Runs, pending expiries, and the working directory archive ledger.

Because the archive wakeup gate is fixed at Space schema 45 (`min_reader_version >= 45`), both `58/58` and expanded `57/57` targets accept working directory archiving enabled (`NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` greater than `0` and `NEHA_WORKER_ALWAYS_ON` not `1`) and source ledger rows in `active`, `archiving`, or `restoring` state. An active archive row contributes `min(last_awake_at + NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS, unassigned_since)` only while archiving is enabled; an in-flight `archiving` or `restoring` row contributes a 60-second resume deadline from the migration time even when archiving is disabled or always-on; an `archived` row contributes nothing; a Space with no due work has no row. The first Space open after a disabled period refreshes the ledger deadline. A Host schema 15, 16, or 17 source copies `host_spaces.compute_pool` after validation, starts missing Host schema 16 plugin or OAuth tables empty, and leaves missing Host schema 17 invitation landing columns `NULL`.

The target must be empty on the first run. `--resume` deletes (through the schema owner connection, without needing any runtime-role `events` delete bypass) and recopies the source Space identifiers and all Host tables inside their transactions. It refuses unknown target Spaces and refuses a target that has lease rows (or any legacy `space_snapshots` rows), because that target has already served. Do not start the target until every Space has migrated.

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

A Hosted Computer keeps its working directory at `workspaces/<computer-id>` in the Space home. Every Bot assigned to the Computer works in its own folder inside that root, `workspaces/<computer-id>/<bot-folder>`; the folder name is locked at Bot creation from its name (a Bot created before readable folder names keeps `<bot-id>`), and a shared Computer keeps a `shared/` folder beside them. One backup copies the root and with it every Bot's files.

A Local Computer is not part of a Space backup. Its pairing in `~/.config/neha/computer.json` and its Bots' folders under each Space's working directory sit on the machine, so back them up there. A new pairing defaults the Local Space to `~/.neha/local` and another Space to `~/.neha/<space-slug>` (Windows `%USERPROFILE%\.neha\local` and `%USERPROFILE%\.neha\<space-slug>`); a saved pairing keeps the root it recorded, such as `~/.neha/computer-workspaces/<slug>` or the version 1 `~/.neha/workspaces`.

| Store | What to copy |
| --- | --- |
| Local | The whole Space home. |
| S3 | The Space home and the objects under the Space's prefix. |
| PostgreSQL | A consistent PostgreSQL database snapshot, the Space home, and the objects under the Space's prefix when the File store is S3. |

The `neha_record_bytes` metric reports the whole PostgreSQL database size, not one Space's share.

With local storage the objects are inside the home, so one copy covers both parts.

For a whole deployment, use `neha deployment backup` and `neha deployment restore`; see [multi-space.md](multi-space.md#backing-up-and-restoring-a-deployment).

Copy the Space home while the Space is stopped, so the record and the objects agree.

The Space never overwrites content-addressed File or installed Plugin objects. It deletes an archived working directory object after a successful restore or failed archive generation, when its Computer is reset or deleted, and every object under a Space prefix when the Space is purged. Rebuildable derived objects and published public snapshots may be replaced in place; a later backup copies their current bytes.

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

Each live Space runs a bounded background maintenance loop that keeps both `events` and `commands` bounded:

- **`events` retention (`NEHA_EVENT_RETENTION_DAYS`)**: defaults to `7` days (valid range `0..=3650`; setting `0` disables `events` pruning). When active, Neha retains the wider of `NEHA_EVENT_RETENTION_DAYS` and the latest `20,000` events behind `last_seq`, and never prunes past `projection_seq`. Each pass commits `meta.floor_seq` first and then deletes rows `<= floor_seq` in bounded 5,000-row transactions (`neha_prune_space_events` on PostgreSQL). A WebSocket subscriber requesting a cursor `< floor_seq` receives `cursor_expired` (or a tail snapshot for legacy clients without the `cursor_expiry` capability) so it resyncs from snapshot instead of skipping pruned events.
- **`commands` receipt TTL (7 days)**: idempotent command replays read only the `commands` receipt (`last_seq` and `result`) and never re-scan `events`. Settled receipts older than 7 days are pruned in bounded 5,000-row transactions while always preserving in-flight claims (`result IS NULL`), unsettled `running`/`queued` placeholders, and receipts referenced by active (`queued`/`running`/`waiting`) Runs. Legacy pre-schema-48 receipts (`created_at = 0`) are only swept once their `last_seq <= meta.floor_seq`.
- **O(1) Run actions and bounded hot state (schema 49)**: `proj_run_actions` is the single source of truth for Run Actions (including `screenshot_generation` for active Runs, cleared on `RunFinished`); once `min_reader_version >= 49`, `proj_runs.actions_json` stores `"[]"` instead of rewriting a quadratic JSON array on every step. Message reply/handoff/delivery cursor reads use `proj_messages.bot_id` (`proj_message_cursors` remains dual-written across schema 48/49 rolling upgrades). Standing Work hourly admission checks query `proj_standing_firings` (`proj_standing_firings_admitted`) and unfired quiet Watcher runs in SQL instead of holding `standing_admissions` in memory, and finishing a `Waiting` Run expires its pending Approvals in the same commit.
- **SQL-backed large collections and 0-row hot eviction (schema 50)**: `tasks`, `approvals`, `page_acls`, `memories`, `vault_requests`, and `vault_uses` are evicted to 0 rows in hot `State` and served directly from their authoritative SQL tables (`proj_tasks` with the `proj_tasks_group_thread`, `proj_tasks_bound`, and `proj_tasks_assignee` indexes, `proj_approvals`, `proj_pages`, and the `memories`, `vault_requests`, and `vault_uses` tables). Wait expiry tracking (`WakeupState`) and active-Run Vault grants (`vault_run_grants`) stay bounded in memory without hydrating full collection history on cold open. Across schema 49/50 rolling upgrades, `memories`, `vault_requests`, and `vault_uses` dual-write to `space_entities` until `min_reader_version >= 50` and reconcile automatically on failover if a schema 49 writer lagged ahead of `meta.v50_tables_seq`.
- **Canonical core runtime entity tables and `proj_message_cursors` Phase B retirement (schema 51)**: the 7 core runtime entity kinds (`bot`, `computer`, `computer_grant`, `chat`, `group`, `board`, `standing_work`) are promoted out of `space_entities` into 9 canonical relational tables (`bots`, `computers`, `computer_grants`, `chats`, `groups`, `group_members`, `boards`, `board_grants`, `standing_works`) hydrated directly into Hot `State` and queried directly by cold Space reads (`departure_impact_direct`, push Bot name resolution). Across schema 49/50 -> 51 rolling upgrades, those 7 kinds dual-write to `space_entities` until `min_reader_version >= 51`, reconcile automatically on failover against `meta.v51_tables_seq`, and drain in bounded 5,000-row batches on `migrate-schema --contract`. The retired `proj_message_cursors` table stops being read or written in schema 51 (dropped on SQLite upgrade and dropped on PostgreSQL `--contract` once N-1 schema 50 Pods exit).
- **Canonical config, consent, preference, and active-run tables (schema 52)**: all remaining 31 entity kinds are promoted out of `space_entities` into 18 canonical relational tables (`space_settings`, `space_users`, `providers`, `models`, `approval_rules`, `skills`, `mcps`, `plugins`, `vault_entries`, `user_preferences`, `notification_mutes`, `first_use_consents`, `script_run_consents`, `owner_computer_consents`, `screen_generations`, `screen_moves`, `active_runs`, `active_run_entries`) plus three additive columns on `proj_questions` (`call_index`, `answer_app_context_seq`, `answer_app_context_json`). Cold offline directory reads (`read_directory_direct`, `read_roster_watermark`) read directly from `space_users` and `space_settings`. Once contracted at schema 52 (`min_reader_version >= 52`), `space_entities` receives zero live reads and zero live writes.
- **`space_entities` retirement and pure canonical hydration (schema 53)**: the legacy `space_entities` KV table, dual-write materializer, and v50–v52 failover reconciliation bridges are removed. Hot Space state (`SpaceDirectoryCache`) hydrates exclusively from canonical relational tables. SQLite upgrades backfill any pre-v52 `space_entities` rows into the v50/v51/v52 canonical tables and then drop `space_entities`; PostgreSQL clusters must contract to Space `52/52` before expanding to schema 53, where `--expand` preserves `space_entities` with forced RLS for live schema 52 Pods and `--contract` drops `space_entities` once every schema 52 Pod exits.
- **Canonical table renames and `runs.actions_json` removal (schema 54)**: the 14 remaining `proj_*` tables are physically renamed to their clean canonical names (`messages`, `threads`, `files`, `file_scopes`, `runs`, `run_actions`, `approvals`, `questions`, `pages`, `page_versions`, `compactions`, `tasks`, `standing_firings`, `group_bot_activity`), `messages_fts` replaces `proj_messages_fts` on SQLite, and the legacy `runs.actions_json` column is dropped (`run_actions` is the sole store for Run Actions). SQLite upgrades rename the 14 tables, drop legacy `proj_*` indexes, rebuild `messages_fts`, and drop `runs.actions_json` in place. PostgreSQL `migrate-schema --expand` creates the 14 clean tables (PK-only during Phase 1), installs forward mirror triggers and temporary delete capture, keyset-backfills existing `proj_*` rows in 5,000-row per-Space transactions, builds all 56 clean table indexes (53 B-tree and 3 `pg_trgm` GIN) concurrently (`CONCURRENTLY`), and attaches reverse mirror triggers (`runs -> proj_runs` supplying `'[]'` for `actions_json`) so N (schema 54) and N-1/N-2 (schema 52/53) Pods coexist with zero downtime; `migrate-schema --contract` drops reverse triggers, all 14 `proj_*` tables, and all mirror functions once every N-1 Pod exits.
- **Ordered Message Files (schema 55)**: `messages.files_json` stores the ordered File ids of a Message so one Message can carry up to ten Files; `messages.file_id` remains the first File for older readers, and rows without `files_json` fall back to that single id. The column is nullable and additive: SQLite upgrades add it on open, PostgreSQL `--expand` adds it with `ADD COLUMN IF NOT EXISTS`, and N-1 schema 54 Pods keep reading the same rows.
- **Public Page links projection (schema 56)**: `page_public_links` stores one active public-link token digest per published Page (with a unique `page_public_links_token` index per Space). The table is additive and starts empty on upgrade from schema 55.
- **Persistent Run finish times, Bot/handoff/FileScope indexes, and strict purge guard (schema 57)**: `runs.finished_at` persists terminal Run completion timestamps directly on `runs` so Run history and detail reads retain `finished_at` even after `events` retention pruning removes older `RunFinished` rows; existing terminal Runs are backfilled from unpruned `events` in bounded 5,000-row batches on SQLite upgrade and on PostgreSQL `--expand` / `--contract` (and reads `COALESCE` to `events` while N-1 schema 56 writers are active). Three portable secondary indexes (`messages_bot_chat`, `messages_handoff_chat`, `file_scopes_author_chat`, built with `CREATE INDEX CONCURRENTLY` on PostgreSQL) eliminate full-table scans on Bot-affected Group lookups. Offline `migrate-db --resume` and rollback cleanup delete Space rows through the owner connection, allowing PostgreSQL `--contract` (and fresh schema 57 baselines) to remove the `neha.migration_resume` GUC bypass from `neha_purge_space_events*` so the runtime role can only purge a `draining` Space.
- **Per-User Library pins (schema 58)**: `library_pins` stores each User's pinned Files and Pages per Bot or Board Library scope (`(space_id, user_id, scope_id, item_kind, item_id, pinned_at)` on PostgreSQL, capped at 50 pins per User and scope). The table is additive and starts empty on upgrade from schema 57.
- **Attention digest watermarks (schema 63)**: `digest_watermarks` stores each User's acknowledged Attention Digest cursor (`user_id`, `seen_seq`, `seen_at`; PostgreSQL adds the `space_id` key and row-level security) so the "seen" state survives a restart or Pod failover. The table is additive, starts empty on upgrade (the first digest falls back to the process baseline), and is removed when the User leaves the Space. Shared Board outcomes use the existing `tasks` rows and conversation Grants; no Event is added.
- **Paired direct-access P2P peers (schema 64)**: `p2p_peers` stores the paired direct-access peer endpoints of a Space: endpoint id, Client or Computer kind, owning User, optional session or Computer binding, device name, and creation and revocation times. It is an auxiliary table written and read directly beside the record, not projected from Events, and starts empty on upgrade. Offline migration copies it; Space transfer strips it.
- **Public Bot template links and starter prompts (schema 65)**: `bot_template_links` stores one row per Bot for its public Bot template link: the active token digest, publish and update times, event sequence, and a revocation tombstone (`revoked_at`) that clears the digest. The nullable additive `bots.starter_prompts_json` column stores up to three starter prompts and reads as empty for older rows. SQLite upgrades add both on open and PostgreSQL `--expand` installs both, so schema 64 readers keep working. Offline migration copies both, and a schema 64 source's missing table and column start empty; Space transfer strips `bot_template_links`.
- **Batch-scoped cold snapshots for B/C tables (M1.2)**: Hot `SpaceDirectoryCache` (`State`) keeps only Class A configuration, roster, and routing entities, active Runs, and pending or active-Run Questions. Messages, Files and File scopes, Group Threads, Pages and versions, Page ACLs, Tasks, Approvals, Memories, Vault requests and uses, Compactions, Standing Work firings, terminal Runs, and historical Questions are not resident in Hot state: the reducer reads and writes them through a batch-scoped cold snapshot, and each commit writes their canonical SQL rows in the same transaction. `RunFinished` moves the terminal Run into the cold snapshot, closes its pending Questions, and evicts those Questions (and any other non-pending Question of that Run) from Hot state in the reducer. A `Change::Evict` removes a key from Hot state without emitting a SQL delete; no post-commit cold-history eviction pass remains.

## Verify database integrity offline

Hot startup checks `events` boundaries in O(1) against the primary-key index (no full-table `COUNT(*)` scan). When a projection cursor lags `last_seq` at or above `meta.floor_seq`, startup hydrates the projected state and replays only the tail incrementally (`projection_seq + 1 ..= last_seq`) on both SQLite and PostgreSQL. Once `meta.floor_seq > 0` (after event pruning), startup refuses any `seq=0` rebuild and fails closed rather than clearing authoritative tables.

PostgreSQL requires Space schema 56 or newer and treats canonical tables as authoritative: when any projection trust marker is missing, malformed, incompatible, or otherwise untrusted, runtime startup fails closed with a corrupt-record error instead of clearing projection tables or replaying history from `seq=0`. SQLite keeps the `seq=0` rebuild for Spaces created before schema 56 and for interrupted rebuilds: it deletes rows in bounded 5,000-row transactions, keeps Hot state to active Runs and pending or active-Run Questions between replay batches, and checkpoints `meta.rebuild_cursor` so an interrupted rebuild resumes cleanly. `neha migrate-db` also rebuilds target projections from `seq=0` in its offline migration transaction when the source cannot be certified.

Projection writes keep `hot_state_manifest_version = "32"` everywhere (append markers, export and import manifests, rebuilds, and offline migration writes) so rolling N / N-1 upgrades stay compatible. Reads accept canonical decimal markers from `"32"` upward (`MIN_COMPATIBLE_MANIFEST_VERSION`) and reject older, malformed, leading-zero, or missing markers; `min_reader_version` and schema versions remain the hard compatibility gates. Export archives always carry manifest version `"32"`, and an import accepts a compatible forward manifest before writing `"32"`.

To run a full offline event-continuity (`COUNT(*)`, `MIN(seq)`, `MAX(seq)` over `(floor_seq + 1)..=last_seq`) and projection check without modifying the database:

```bash
# Single SQLite Home or Hosting root
neha db verify --data /path/to/home

# PostgreSQL deployment (all Spaces in host_spaces, or one Space)
NEHA_DATABASE_URL=postgres://... neha db verify
NEHA_DATABASE_URL=postgres://... neha db verify --space <space-id> --json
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
