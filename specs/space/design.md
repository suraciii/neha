# Space

[product.md](product.md) states what a Space is for its Users. This page states where a Space keeps its record and the bytes of its Files, how the record grows, and who can read it.

## Authority

Owned by space. Every other topic depends on a Space to hold its Record. The Control Plane owns Account, credential, Session, invitation, and Space-directory operations; the Command surface owns Space work, including role changes and ownership transfers.

## Laws

1. The Space is the only writer of the record.
2. A Space keeps its record in one database.
3. An Event does not change once it is in the record.
4. A reader skips an Event it does not understand only when its kind affects presentation alone.
5. A listener beyond the Space's own machine requires TLS or a trusted proxy that terminates it, and the Space refuses to start without either.
6. The Space checks `Host` and `Origin` before it authenticates a request, except that a request that carries a bearer token skips the `Origin` check.
7. The GUI, the CLI, and a Bot's loop reach a Space through the Command surface for every action except the transfer of a File's bytes.
8. A command runs once, however many times its caller sends it.
9. A caller and a Space agree on a version before the first command.
10. A command, its Events, and the work it starts are stored together or not at all.
11. A command names a File by its id, and a File's bytes travel over HTTP beside the Command surface.
12. A command that starts a run confirms when the Space queues the run, and its first result names the run and the place it holds.

## The listener

A Local Space listens on loopback behind its stable `.localhost` origin, and MAY also serve one external HTTPS origin in `SingleOrigin` mode. [Dual origin](#dual-origin) states both. A Hosted Space listens behind its Deployment's origin: one origin in `SingleOrigin`, or `<address>.<domain>` in `Subdomain`.

A public origin names the TLS proxy in front; the Operator keeps the Space's listener off the public network. A SingleOrigin origin also serves `/api/host/*` for the Control Plane and shares one Host Session cookie with the default Space.

A Space trusts a forwarded client address only from a proxy the Operator names in `NEHA_TRUSTED_PROXIES`. A loopback peer is not a proxy by itself: a same-host proxy MUST be named explicitly, including one that connects over loopback.

Any process on the machine, including a sandboxed one, shares that peer address. An Operator MAY name proxies by address, CIDR, or authenticated internal proxy identity.

Cluster deployments MUST NOT rely on single-lookup proxy DNS where proxy Pods change address. In Cluster mode, `NEHA_TRUSTED_PROXIES` MUST contain only IP addresses or CIDR ranges. A Cluster Space MUST refuse to start when `NEHA_GATEWAY_SECRET` is absent or invalid.

The Space reads a forwarded client address only from a trusted peer, and only from the last value of the request's `X-Forwarded-For`. A Cluster Space authenticates Gateway traffic with a trusted CIDR plus a signed internal header or mTLS, and MUST NOT trust Workers as forwarded-address proxies.

The signed header is `X-Neha-Gateway-Signature: t=<unix-seconds>,v=<hex-hmac-sha256>`. Its HMAC covers `<method> <request-target>\n<t>\n<host>`, where the request target includes the path and query. The timestamp MUST be within 30 seconds of the Space's clock.

When `NEHA_GATEWAY_SECRET` is set, forwarded addresses and `/internal/*` routes require both a valid signature and a source in `NEHA_TRUSTED_PROXIES`. Cluster loopback peers have no exception. When the secret is absent, Local and Standalone trust only the proxies named in `NEHA_TRUSTED_PROXIES`; a loopback peer is not trusted implicitly.

A Cluster TLS edge and Gateway MUST configure a WebSocket idle timeout of at least 300 seconds.

It counts sign-in limits for that address; a request from any other peer is counted by its own address.

## Dual origin

A Local Space in `SingleOrigin` mode MAY serve one external HTTPS origin beside its loopback origin. A `Subdomain` deployment serves its configured origin alone and MUST NOT name an external origin, and every Hosted listener keeps the rules [The listener](#the-listener) states.

The external origin is named by `--domain <host>` as `https://<host>`, or by `NEHA_PUBLIC_URL` as a full origin.

It MUST be a canonical HTTPS origin with no path, query, fragment, or credentials, and it MUST differ from the loopback origin. A Local Space that names any other value refuses to start.

The loopback origin stays `http://neha-<hash>.localhost:<port>` at the listener's current port. The external origin reaches the same listener through the User's TLS proxy, which MUST preserve the request's `Host` and terminate TLS.

### Host routing

| Request `Host` | Resolved origin | Response |
| --- | --- | --- |
| The loopback browser origin | `LocalLoopback` | Serves pages and APIs with the `neha_host` cookie and no HSTS. |
| The configured external origin | `ExternalHttps` | Serves pages and APIs with the `__Host-neha_host` cookie and HSTS. |
| A loopback alias: `127.0.0.1`, `localhost`, or `[::1]` with any port | `LocalAlias` | A browser navigation redirects with `307` to the loopback browser origin, preserving path and query. |
| Any other value, including none | None | Refused before authentication. |

A `LocalAlias` request owns no browser Session, so it sets and reads no session cookie.

### Origin and cookie invariants

A browser request that carries an `Origin` MUST name the request's resolved origin; an answer whose `Origin` names another site is refused with `403`. A top-level navigation MAY omit the header, and a request that carries a bearer token skips this check.

The loopback origin sets `neha_host` without `Secure`. The external HTTPS origin sets `__Host-neha_host` with `HttpOnly`, `Secure`, and `SameSite=Strict`.

A cookie from one origin MUST NOT authenticate the other. Ordinary sign-out ends the Session of the browser that asked. Sign-out everywhere ends every Session of the Account, and a password change ends every other Session, whichever origin holds it.

HSTS MUST be sent only from the external HTTPS origin, and the loopback origin MUST NOT send it.

The Content Security Policy's `connect-src` MUST name the request's resolved origin and its `ws://` or `wss://` form.

The `Local Computer` ticket endpoint MUST answer only a direct loopback peer on a local authority with no forwarding marker. It MUST refuse an external-origin request, even one a same-host proxy forwards.

A passkey ceremony takes the RP ID from the host of the request's resolved origin. The external origin therefore uses its own host, and the loopback origin uses its own host.

The deployment configuration reports the external origin and the deployment mode; [Client](../client/design.md#settings-discovery) owns those fields.

## The deployment policy

One resolved `DeploymentPolicy` supplies each Deployment's `UxMode`, `AddressMode`, `SecurityPolicy`, and `max_spaces`. The policy is resolved once at start and holds for every Space in the Deployment.

| Policy field | Contract |
| --- | --- |
| `ux_mode` | `single` hides Your Spaces and multi-Space Operator controls (Hosted `single` still exposes single-Space `/admin`; Local hides `/admin`); `multi` shows all |
| `address_mode` | `AddressMode::SingleOrigin { default_address }` or `AddressMode::Subdomain { domain }` |
| `security.require_email` | True for every Hosted Deployment and false for Local |
| `security.allow_stdio_mcp` | Controls whether a Space starts a `stdio` MCP server |
| `security.allow_private_endpoints` | Controls whether tenant endpoint requests MAY reach private addresses; defaults to true for Local and single-Space, false for multi-Space, and MAY be overridden by `NEHA_ALLOW_PRIVATE_ENDPOINTS` |
| `security.outbound_proxy` | Optional HTTP(S) proxy (`NEHA_OUTBOUND_PROXY`) dedicated to tenant outbound requests; when set, tenant requests route through this proxy and delegate egress filtering to it while Operator Deployment Providers and system-internal pools stay direct |
| `security.outbound_allowlist` | Optional CIDRs, IPs, and hostnames (`NEHA_OUTBOUND_ALLOWLIST`) admitted when `security.outbound_proxy` is unset; setting a non-empty allowlist narrows `security.allow_private_endpoints` to false unless `NEHA_ALLOW_PRIVATE_ENDPOINTS` explicitly overrides it |
| `security.allow_process_master_key` | Always false; every Space owns one master key |
| `max_spaces` | The Deployment's Space limit; single mode permits only its default Space |

`security.allow_stdio_mcp` follows the Space's runtime boundary, not the presence of a Supervisor alone. A `Local Space` keeps its host-native `stdio` sandbox even when a Supervisor supplies its worker-backed Hosted Computers. A non-containerized Standalone Space allows `stdio` only when it has no Supervisor.

A containerized Space (`NEHA_CONTAINERIZED=1`, which the Space image sets) refuses `stdio` even when its Workers are disabled. An existing container deployment thus never becomes allowed through a missing environment variable. Multi-Space and Cluster deployments refuse `stdio` unconditionally.

## The Command surface

The Command surface is the set of commands a Space accepts and the Events it sends. Every browser client, CLI, and Bot's loop reaches a Space through it for Space work. One definition produces the Space's types and the clients' types.

The Control Plane owns Account, passkey, Authenticator, Session, password, invitation, and device-code operations over `/api/host/*`. A Space delegates its Members and Invitations operations through `/api/space/*`; it holds no second Account or Session authority and exposes no Space-local sign-in route.

Every Space also serves unauthenticated `GET /api/space/bootstrap` behind its `Host` and `Origin` guard with `Cache-Control: no-store`. The answer carries only `ux_mode`, `address_mode`, `deployment_mode`, and `root_origin`, and MUST NOT reveal `space_id`, `space_name`, or Account or Member data.

In `SingleOrigin`, `root_origin` is the request's resolved origin, so an external client never learns a loopback listener. In `Subdomain`, `root_origin` comes from the Control Plane session authority, and the Space answers `503 Service Unavailable` when that authority cannot resolve it.

A command carries an identifier from its caller, the scope it acts in, and its parameters. A caller that sends a command again receives the result of the first one, or a conflict.

A Chat Message send that queues a Run settles when the Message and its Run are recorded. Its result names the Message, the sender, and every target Run it queued or resumed. A record written before this rule keeps `neha.run.queued.settles_command = true` and settles when its Run ends.

A command is accepted when the Space holds it, committed when the record holds it, and confirmed when its effect outside the Space is done. That effect is the run's place in the queue when the command starts a run. The Space reports each stage separately to the caller.

### Reading what waits

`attention_list` is a read-only command with no parameters. It answers `AttentionListResult { items: [AttentionItem] }`, the one authoritative list of requests that wait for the caller across every Chat and Group, ordered by `(created_at ASC, id ASC)`.

An `AttentionItem` names the request `kind` (`approval`, `question`, `credential`, or `takeover`), its `conversation` and `conversation_kind` (`chat` or `group`), the `bot`, the waiting `run`, the request `id`, `created_at`, the `waiting_on` User, a one-line `summary`, and its optional `expires_at`.

`created_at` is the request identifier's UUID version 7 creation instant. The payload field that matches `kind` is present: `approval` (the same full or bounded audience card `approval_list` answers), `question`, `request`, or `wait`.

| Kind | What waits | Who reads it |
| --- | --- | --- |
| `approval` | An unanswered, unexpired Approval | The acting User in a Chat; any `Post` member in a Group, projected when they are not the acting User. A Space management Approval MAY be answered only by the acting User or the Bot's owner |
| `question` | An open, unexpired, undecided Question | The acting User in a Chat; any `Post` member in a Group |
| `credential` | An unanswered, unexpired credential request | Strictly the acting User, even in a Group |
| `takeover` | A takeover request whose answer is not `Not now` | Strictly the acting User |

Every item also requires the account's current access to its Conversation and Bot. Losing that access or the Bot's Group grant removes an item. A lost `Post` role removes an ordinary Group Approval or Question; a Space management Approval keeps the acting-User-or-owner rule.

The list is derived from live state and follows the access rules of the commands that answer each kind. This command adds no Event, table, or persisted state. An answer, skip, expiry, or Run end removes its item as soon as the record applies it, so a calibrating client that then follows Events reads the same set.

### Versions

A caller MUST speak a protocol version in `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION`, which is 30 through 30. A Space MUST refuse every other version and name the window in its refusal, before it accepts a command. An older client receives the upgrade refusal rather than a JSON decoding error for a removed command.

Version 28 added closed-enum values a 27 reader cannot decode: `ApprovalMode::Auto`, `UsageCallKind::Review`, and `ApprovalReason::Review`. The window therefore admits only this build's version. A later release widens it once the previous reader is proven to read the current payloads.

A Space MUST answer `hello` in the caller's version: `ServerFrame::Hello.version` echoes the version the caller sent. A caller inside the window that asserts its own version therefore still reads the connection. Server-to-client payloads MAY gain fields, and a reader MUST ignore a field it does not know.

A new variant of a closed enum the Space sends MUST be gated by a new capability the caller declared. This covers envelope enums (`ServerFrame`, `ErrorCode`, `EventKind`, `DispatchTarget`, `HostFrame`) and response enums (`ApprovalMode`, `ApprovalReason`, `RunStatus`, `UsageCallKind`), because an older reader cannot decode an unknown variant.

Removing a field or changing its meaning MUST keep the old form for one release before its removal advances `MIN_PROTOCOL_VERSION`.

The Command surface carries none of these identity commands:

| Identity commands absent from the surface |
| --- |
| `AuthenticatorStart`, `AuthenticatorConfirm`, `AuthenticatorRemove`, `AuthenticatorReset` |
| `PasswordChange`, `SessionList`, `SessionRevoke`, `SessionRevokeAll` |
| `InvitationCreate`, `InvitationCreateLabeled`, `InvitationList`, `InvitationRevoke` |
| `DeviceApprove`, `DevicePreview`, `DeviceDeny` |

`user_set_role` and `user_transfer` remain on the Command surface and write Record Events. No command forwards an old identity command to the Control Plane.

A caller and a Space tell each other what they can do. A missing capability that is optional fails only the command that needs it. A missing capability that protects data or authority ends the connection and names the upgrade.

A caller declares the Presentation Event kinds it reads as a capability. The Command surface defines the capability names and the fixed set of kinds each one admits; [Events](#events) states how a later kind reaches a caller. A capability admits no kind added after it was published; a later kind needs a new capability name.

| Capability | Advertised by | Contract |
| --- | --- | --- |
| `subscribe_tail` | Space `Hello` | The Space accepts `Subscribe { tail: true }` and starts at the current end of the record. |
| `cursor_expiry` | Caller `Hello` | The Space sends `CursorExpired` when a cursor is more than 2000 Events behind. |

| Capability | Kinds it admits |
| --- | --- |
| `memory` | `neha.memory.added`, `neha.memory.removed`, `neha.memory.answered` |
| `compaction` | `neha.chat.compacted` |
| `plan` | `neha.run.planned` |
| `package_report` | `neha.plugin.reported` |
| `vault` | `neha.vault.requested`, `neha.vault.saved`, `neha.vault.answered`, `neha.vault.declined`, `neha.vault.removed`, and `neha.vault.used` |
| `vault_update` | `neha.vault.updated` |
| `vault_structured` | `neha.vault.request_granted` |
| `screen` | `neha.computer.control`, `neha.run.waiting`, `neha.run.resumed` |
| `in_flight_mode` | `neha.user.in_flight_mode` |
| `approval_mode` | `neha.user.approval_mode` |

A caller that names `vault_structured` reads the schema-shaped fields of a Vault request, save, and update. A caller without it receives their earlier shape and reads no grant Event.

A caller that names the `thinking` capability reads a Model's thinking mapping in Provider Event payloads and the `off` thinking level. A caller that does not receives the shape written before those existed: Provider Model Events carry no mapping, and a Bot set to `off` arrives as a level clear.

A caller that names the `model_metadata` capability reads a Model's resolved metadata and the fields an Admin stated: `source`, `overrides`, `display_name`, `status`, and `release_date` on Model entries, and `metadata_vendor` and `discovery_mode` on a Provider. A caller that does not receives the shape written before those existed, and the Space keeps those fields out of the Provider Event payloads it sends.

A metadata reader that also names `model_metadata_fields` reads `metadata_unavailable` and the per-field `field_sources`; a reader that names only `model_metadata` keeps the earlier metadata shape.

A caller that names `model_pricing` reads `pricing` on Model entries and `owner` on Personal Providers; a caller without it omits those fields from Provider Event payloads.

Turning full access on needs the consent version the Space states. An older caller that sends none is refused, and nothing is recorded.

A request that names a working directory carries its write authorization, so a client written before the marker existed is refused and told to upgrade. The CLI sends the marker with `--cwd`; the browser composer names no directory.

### Streams

A client reads Events from a cursor and resumes from it after a reconnect. `Subscribe { tail: true }` starts at the current end of the record without reading history.

For a tail subscription, the Space subscribes to live Events before it reads `last_seq`. It sends an empty `Snapshot` at that cursor, then sends later Events.

The Space catches up a cursor gap of at most 2000 Events. A gap of 2001 Events is expired, and a future cursor starts at the current end.

| Condition | Space response |
| --- | --- |
| `tail: true` takes precedence over `cursor` | Empty `Snapshot` at `last_seq`, then live Events. |
| Cursor gap at most 2000 | Bounded catch-up `Snapshot` pages, then live Events. |
| Cursor gap more than 2000 and caller names `cursor_expiry` | `Error` with no id and code `CursorExpired`; the socket stays open for a new `Subscribe`. |
| Cursor gap more than 2000 and caller omits `cursor_expiry` | Empty `Snapshot` at `last_seq`, then live Events. |
| Cursor after `last_seq` | Empty `Snapshot` at `last_seq`, then live Events. |

A lagged live queue uses the same window and responses. An expired cursor never starts an unbounded catch-up.

## Pairing

A machine pairs with a Space by polling it: the machine starts a pairing and shows a code, and a signed-in User enters that code on any client. The Space bounds how many pairings wait and how many one source starts; a full queue refuses a new start.

A Computer the Space creates from a pairing takes the machine name the pairing carried and belongs to the User who approved it. The Space publishes the Computer only after the machine's token is final, so a crash between the two is reconciled on the next start rather than publishing a pairing the machine cannot use.

A local ticket route answers only a direct loopback request with no forwarded header, so a public origin does not expose it.

## Storage

The Deployment root contains `host/` for Control Plane state and `spaces/<space_id>/` for each Space home. A SQLite Control Plane database lives under `host/`; each Space keeps its database, Workspace roots, and secrets under its own home.

An old flat single-Space home is refused at start with an error that names the required layout.

A Space keeps its record in one database behind a storage seam: SQLite by default for Local and Standalone deployments, or PostgreSQL. Standalone deployments MAY choose SQLite or PostgreSQL; Cluster deployments MUST use PostgreSQL.

SQLite and PostgreSQL use separate backend implementations behind shared store traits. In PostgreSQL, Space tables scope every row by `space_id`, and each Space node shares one connection pool with per-Space concurrency limits.

Space schema 39 drops the 7 retired Space-local identity tables (`tokens`, `sessions`, `device_logins`, `invitations`, `invitation_notices`, `authenticators`, `passkeys`). SQLite drops them in place during the schema 39 migration; PostgreSQL preserves them across `--expand` for rolling N-1 compatibility and drops them during `--contract`. Fresh databases create none of them.

Background singleton jobs (deleted-Space purge, member-cleanup retries, and wakeup scans) MUST use database lease rows or transaction-scoped locks (`pg_try_advisory_xact_lock`). A Space MUST NOT use session-scoped advisory locks, keeping compatibility with PgBouncer transaction pooling.

A Cluster deployment MUST refuse to start when the database is SQLite, when the File store is local, or when the deployment key-encryption key is absent.

A File's bytes live in the File store. A single-Space Deployment names the store in the Space's configuration: a directory in the Space home, or one prefix of an S3-compatible bucket. Cluster deployments MUST use an S3-compatible File store.

A multi-Space Deployment names one Deployment store, and each Space's objects live under one derived prefix of it.

A multi-Space Deployment resolves its File store from `NEHA_STORAGE_*`, then `<root>/host/config.toml`, then the deployment root `config.toml`, then the local default. Each hosted Space writes under `<base prefix>/spaces/<space_id>/`; the base prefix is empty for a Space that owns a deployment-level empty prefix. Two Spaces MUST NOT share a File store prefix.

A Space's `<home>/config.toml` MAY name an Auto review Model in `[approvals]`. `review_model` is a Model identifier or a Provider's Model name, and `review_timeout` is a duration from 1 second through 30 seconds that defaults to 10 seconds.

An absent section, an unresolvable Model, or a missing Provider key keeps Auto review at the Standard rules; the start does not fail. The file refuses an unknown key or an invalid value.

The deployment checks the File store before it serves: credentials or configuration the store rejects refuse the start, and a store that is only unreachable lets the deployment start while File operations answer unavailable.

An object in the File store is named by its content hash, and the name is the same on every backend. The Space stores one copy of each content, and every File with that content shares it.

The Space writes a File's bytes before the record that names it. The record never names bytes the Space does not hold.

An active Space's File store only grows: the Space never overwrites an object and never deletes one.

When a Deleted Space's retention period ends, the deployment's purge removes every object under that Space's derived prefix. A purge removes the objects only after the Space's record is gone, never touches another Space's prefix, and is idempotent. A failure keeps the Space's Hosting row so the next maintenance round retries.

Durable per-Space and Cluster auxiliary state lives in the database or File store so Cluster Space nodes hold no persistent local volumes:

| Auxiliary state | Authoritative store |
| --- | --- |
| Web Push subscriptions | Database table `push_subscriptions` |
| Sealed Provider, MCP, VAPID, and Worker secrets | Database table `space_secrets` |
| External chat connections, routed message ids, Approval tags, and Run origins | Database tables `channel_connections`, `channel_inbound_messages`, `channel_approval_tags`, and `channel_run_origins` ([Chat channel](../channel/design.md#storage)) |
| Multi-Space pairwise subject key (`host.key`) | Encrypted `host_config` table or cluster Secret |
| Transient Cluster auth challenges, handoffs, and sign-in rate limits | Database tables ([Identity](../identity/design.md#cluster-deployments)) |
| Installed Plugin archives | File store ([Plugin](../plugin/design.md#plugin-archive)) |

Ephemeral scratch data and model catalog caches live in memory or ephemeral container storage. A Standalone backup copies the Control Plane state, every Space home, and File store objects; a Cluster backup uses native PostgreSQL and S3 snapshots plus the deployment key-encryption key. An offline logical migration command (`neha migrate-db`) moves a stopped Standalone SQLite Deployment into PostgreSQL.

The Operator MAY configure server-side encryption with a KMS key (SSE-KMS) for the objects in an S3-compatible bucket.

Storage is one seam: above it, no directory name and no bucket name appears.

### Entity and projection tables

Schema 37 adds `space_entities` and 13 core projection tables: `proj_messages`, `proj_threads`, `proj_files`, `proj_runs`, `proj_run_actions`, `proj_approvals`, `proj_questions`, `proj_pages`, `proj_page_versions`, `proj_compactions`, `proj_tasks`, `proj_standing_firings`, and `proj_group_bot_activity`. Its expand phase also adds the Subagent Run columns to `proj_runs` idempotently for an existing version-37 database; the physical schema version stays 37.

Schema 38 adds `run_reasoning`, `run_metadata`, `proj_file_scopes`, `proj_message_cursors`, and the billing tables `usage_records`, `space_quota_policy`, and `space_member_quotas`. `proj_file_scopes` keys `(chat_id, file_id)`; `proj_files` keeps one row per File ID for downloads. `proj_message_cursors` keys `(chat_id, message_id, seq)` for compaction and the Thread handoff budget; `proj_messages` keeps one row per ID for point reads and search.

Schema 40 adds `compute_usage_records`, the Hosted Compute ledger [Billing](../billing/design.md#ledgers) owns. The table is auxiliary: it never enters the record, and no projection certifies it.

The Control Plane database holds additive Deployment billing tables: `host_deployment_config`, `host_providers`, `host_models`, `host_space_credits`, `host_account_initial_credits`, `host_space_credit_grants`, `host_deployment_usage`, and `host_deployment_compute_usage`.

The projection trust marker MUST certify every projection table. A database whose marker predates `proj_file_scopes` or `proj_message_cursors` MUST replay its record from seq0 and rebuild the entity cache and every projection table before certifying the new manifest. The manifest MUST NOT be re-signed over a cursor whose writer predates a table the marker cannot prove.

`space_entities` stores versioned internal entity DTOs. Each projection table stores one read-model row shape. The projection tables MUST NOT become a second authority for the Event record.

SQLite MUST keep the standard rowid for every new business table. Business columns MUST use only `TEXT`, `BIGINT`, `INTEGER`, or `BYTEA`. PostgreSQL MUST prefix every primary key and index with `space_id`.

SQLite MUST also create the `proj_messages_fts` FTS5 virtual table with the `trigram case_sensitive 1` tokenizer. Its shadow tables MUST NOT be treated as business tables. PostgreSQL MUST NOT create an FTS table or FTS shadow tables.

PostgreSQL trigram acceleration is deferred. A later index MUST start with `space_id` and MAY use `btree_gin` with `pg_trgm`. Schema 37 MUST NOT create a text-only GIN index.

Until a compliant index exists, `LIKE ESCAPE '\'` search MUST remain correct. The schema makes no search performance promise.

### Single-writer ownership and fencing

Only one Space process owns a Space at a time, so no authority decision is made from another process's stale projection.

In Local and SQLite Standalone deployments, a start takes an exclusive lock on the Space's `<home>/space.lock` before it reads the Record. A second owner refuses while the first runs.

Any deployment using PostgreSQL (Standalone or Cluster) MUST enforce single-writer ownership in PostgreSQL rather than relying only on `<home>/space.lock`. Cluster deployments coordinate Space Virtual Actors through three PostgreSQL tables:

| Table | Purpose |
| --- | --- |
| `cluster_nodes` | One row per Space Pod (`pod_id`, `pod_addr`, `draining`, `last_heartbeat`) |
| `space_leases` | One row per Space (`space_id`, nullable `owner_pod_id`, monotonic `fencing_token`) |
| `space_next_wakeups` | Earliest due Automation or expiry timestamp per Space (`space_id`, `next_due_at`) |

Liveness tracks Pods rather than individual Spaces so renewals stay proportional to Pod count and never contend with per-Space write transactions. PostgreSQL `now()` is the sole clock for `cluster_nodes.last_heartbeat` and expiry checks.

1. Each Space Pod updates its single `cluster_nodes` row every 3 seconds; a Pod whose heartbeat is older than 15 seconds is expired.
2. Claiming a cold or orphaned Space runs one atomic transaction verifying `owner_pod_id IS NULL` or an expired owner in `cluster_nodes`, setting `owner_pod_id`, and incrementing `fencing_token`. A draining Pod keeps ownership until it releases the Space or expires.
3. **Watchdog self-fencing**: each Pod timestamps heartbeat send start with a monotonic clock and unloads every owned Space after 8 seconds without a successful renewal, before the 15-second expiry.
4. **Database transaction fencing**: every mutating Space transaction MUST assert `SELECT 1 FROM space_leases WHERE space_id = $1 AND fencing_token = $2 FOR SHARE` in the same transaction. This covers `events`, `space_entities`, projection tables, `Identity`, `Vault`, `Secrets`, `Push`, `space_next_wakeups`, and `space_leases` release.
5. **Supervisor epoch fencing**: every Worker lifecycle mutation carries `X-Neha-Epoch: <fencing_token>`. Space disable, delete, or purge MUST atomically increment `space_leases.fencing_token` in PostgreSQL before calling the Supervisor ([Computer](../computer/design.md#lifecycle)).

### Activation, passivation, and cold wakeups

When activating a Space, the owner checks the durable projection marker. When `projection_seq == last_seq` and the manifest matches, the owner hydrates hot control-plane state directly from `space_entities` and its authoritative projection tables (`proj_tasks`, `proj_pages`, `proj_approvals`, and active `proj_runs`) in one read snapshot without replaying `events`. Otherwise, the owner rebuilds `space_entities` and projection tables from `events`.

A Space updates `space_next_wakeups` durably inside every transaction that creates, updates, or fires an Automation, and whenever a waiting Run has a pending unattended request expiry.

Idle passivation triggers when a Space has no connected clients, no active or queued Runs, and no online Computers for its idle window:

1. Verify under `fencing_token` that `projection_seq == last_seq` and `space_next_wakeups` reflects the earliest due wakeup.
2. Unload the local runtime and set `space_leases.owner_pod_id = NULL` under `fencing_token` without deleting the row.

A single elected scanner polls `space_next_wakeups WHERE next_due_at <= now()` every 5 seconds and sends an internal wake request through the Gateway so cold Spaces execute due Automations and unattended request expiries on time.

## Cluster routing

One `neha` binary supports role selection (`all`, `host`, `space`, `gateway`) in Cluster deployments. A stateless streaming reverse proxy (`neha-gateway`) fronts all HTTP and WebSocket traffic, including client connections, Computer channels, and Screen streams, without buffering request bodies.

1. In multi-Space Cluster deployments, root-domain requests load-balance across stateless host handlers (`neha-host` or `neha-space`), and `<address>.<domain>` resolves to `space_id`. In single-Space Cluster deployments, `/api/host/*` routes to those host handlers and every other root-origin path routes to the default Space's owner Pod.
2. Subdomain resolution uses a short-TTL cache plus a short-lived negative cache (invalidated on Space creation) and edge rate limit for unknown subdomains. A subdomain miss triggers one immediate directory refresh before the Gateway returns `404`.
3. The Gateway routes a known `space_id` to its cached `owner_addr`. For a miss or cold Space, HRW selects a healthy, non-draining Pod by the highest `SHA1(space_id || NUL || pod_addr)` score, with `pod_addr` as the tie-breaker.
4. The Gateway sends the selected Pod a signed wake request before it forwards the original request.
5. The Gateway refreshes node membership every 1 to 2 seconds (or via `LISTEN/NOTIFY`) and enforces a 500ms to 1s backend connect timeout so dead nodes fail fast.
6. A Pod that no longer owns the requested Space answers `421 Misdirected Request`. The answer carries `X-Neha-Owner-Addr` when a new owner is known, and is a bare `421` when the Space was just released or is still cold.
7. The Gateway MUST validate `X-Neha-Owner-Addr` against active `cluster_nodes` before caching it. A validated owner needs no directory read: the Gateway caches it and replays a replayable request once.
8. A headerless or unknown-owner `421` MUST clear the cached owner and trigger a directory refresh, single-flight across concurrent callers and cooldown-limited per `(space_id, pod)` (with failed directory reads sharing a global cooldown). The Gateway then routes to the refreshed owner, or falls back to HRW on a non-draining Pod and wakes it.
9. On `421`, the Gateway retries once only for replayable requests (WebSocket upgrades, bodyless requests, or requests using `Expect: 100-continue` before body transmission). Once body streaming has started, the Gateway returns `421` to the caller.
10. On upstream connection failure before request writes, the Gateway refreshes once and retries replayable requests once: same Owner returns `502`, changed Owner receives it, cold Space uses HRW/single-wake; HTTP responses alone trigger neither. A later valid `421` MAY still retry once, for at most three sends total.
11. The connection-failure refresh and the `421` refresh are each bounded to one and never repeat. One request that first fails to connect and then receives a `421` MAY therefore perform two refreshes, one per cause.
12. The Gateway bounds waiting for upstream response headers (`504 Gateway Timeout`) and does not retry timed-out requests. Active request-body streaming extends that deadline, while response streams and upgraded WebSockets remain unbounded by it.

Cross-Pod administrative actions MUST commit durable state in PostgreSQL first, then send a signed internal control request. Hosts send this request directly to the Owner Pod; the Gateway `/internal/*` entry requires a valid signature from a configured trusted-proxy CIDR (`NEHA_GATEWAY_TRUSTED_PROXIES` or `NEHA_TRUSTED_PROXIES`).

Only a Cluster deployment serves `/internal` and `/internal/*`. A Local or Standalone Space answers `404` for the whole tree: its owner applies control in-process and it has no signed Gateway in front of it. A loopback request from a sandboxed Bot therefore cannot reach `session-revoke`, `stop-workers`, or another cross-tenant control action.

- Space disable, Space delete, and departing Member cleanup MUST NOT activate a cold or disabled Space; the Gateway answers `204` when `owner_pod_id IS NULL`, and the Host direct path completes without activation.
- Account disable and root Session revocation fan out to every owned Space the Account belongs to so open sockets close immediately. Each open Space cancels the Account's queued and running Runs; a Space that fails to finish the fan-out answers the Operator with `503` so disabling can be retried.
- If a control request fails, bumped `fencing_token` values fence disabled or deleted Spaces immediately, while per-command session checks and background retries converge membership and session revocations.

The stateless `host` role never opens a Space runtime, accesses the File store, or calls a Worker Supervisor. It reads cold Space projections through the offline backend and delegates cold Worker cleanup to a live Space Pod with signed `POST /internal/spaces/{id}/stop-workers`.

The Host requests synchronous activation and pending Member cleanup with signed `POST /internal/spaces/{id}/unfreeze`. A failed resume restores `status = 'disabled'`.

Disable, Delete, and Restore persist their Worker cleanup intent with the fencing epoch in PostgreSQL. Space maintenance retries that intent until the Supervisor confirms it, so a Host restart or an expired in-memory retry cannot lose Worker cleanup. A failed resume is compensated by the same durable Disable path.

In a Cluster deployment every Space-owning process MUST configure the Worker subsystem explicitly: `NEHA_WORKER_SUPERVISOR_URL` enables it, while `NEHA_WORKERS_DISABLED=true` declares that no Worker lifecycle is available.

Setting both is a configuration error, and setting neither refuses startup. A stateless Host is exempt and still delegates cleanup to Space Pods. Standalone deployments keep the Supervisor optional.

## Schema version

Space schema 39 retires and drops the 7 unused Space-local identity tables (`tokens`, `sessions`, `device_logins`, `invitations`, `invitation_notices`, `authenticators`, `passkeys`) via SQLite migration and PostgreSQL expand-and-contract.

Space schema 40 adds `compute_usage_records` and its indexes, including the partial index over unsynced deployment rows.

Space schema 42 adds `channel_connections`, `channel_inbound_messages`, `channel_approval_tags`, and `channel_run_origins` for the [Chat channel](../channel/design.md#storage), with the poll index and one User-and-kind uniqueness index.

The Space keeps `schema_version` (highest applied migration) and `min_reader_version` (oldest compatible build) inside the record's database, and each build writes the versions it knows.

In Local and Standalone SQLite deployments, a Space migrates an older record in place in one transaction, and a failed migration leaves the version it found. A SQLite migration from schema 38 to 39 MUST drop the 7 retired Space-local identity tables and set both `user_version` and `min_reader_version` to 39.

A SQLite migration from schema 39 to 40 MUST create `compute_usage_records` and its indexes and set both `user_version` and `min_reader_version` to 40.

A SQLite migration from schema 41 to 42 MUST create `channel_connections`, `channel_inbound_messages`, `channel_approval_tags`, and `channel_run_origins` and their indexes and set both versions to 42.

PostgreSQL deployments initialize from the full baseline schema rather than replaying historical SQLite migrations. A fresh PostgreSQL baseline MUST set Space `version = 42` and `min_reader_version = 42` and MUST NOT create the retired Space-local identity tables or `space_snapshots`.

SQLite start applies two gates in order. A Space MUST first refuse `user_version` newer than the build's `SCHEMA_VERSION`, because every reader MUST understand the physical schema.

A Space MUST then refuse `min_reader_version` newer than the build's `SCHEMA_VERSION`, because the writer declares which readers it supports. A build at schema 33 therefore refuses `user_version = 34` even when `min_reader_version = 32`.

A Cluster deployment MUST NOT run implicit destructive migrations on Pod boot. An upgrade MUST run expand before the rolling rollout and keep `min_reader_version` compatible with the previous build.

A contract-ready upgrade MUST then run contract and raise `min_reader_version` after the rollout completes.

On `SIGTERM`, a Cluster Space Pod MUST set `cluster_nodes.draining = true` and drain its owned Spaces concurrently up to bounded concurrency (16 at a time).

Each draining Space waits up to 120 seconds for active Runs to finish the current single Model attempt or single Action without starting a new step or attempt. While held, the Space keeps serving requests. For each Space, the Pod MUST execute in strict order:

1. Flush pending work and commit the drain checkpoint, due-now wakeup (when unfinished work remains), and `lease.release` in one fenced transaction (settling the due-now wakeup and lease release if the checkpoint fails).
2. Remove the Space from the Pod's owned-Space map so subsequent requests for that Space answer bare `421 Misdirected Request`.
3. Close client, Computer, and Viewer WebSockets for that Space with standard close code `1012` (`Service Restart`).
4. Send a fire-and-forget internal wake through the Gateway when unfinished work remains so a new Owner resumes unattended Runs without waiting for a client or wakeup scan.

After every owned Space is released, the Space Pod stops accepting new HTTP connections and lets short in-flight HTTP requests finish before exiting.

On `SIGTERM`, Gateway and Host Pods mark themselves draining so `/readyz` answers `503` while `/healthz` stays `200`, stop accepting new HTTP connections, and let short in-flight HTTP requests finish.

The Gateway then closes every upgraded WebSocket tunnel with a `1012` (`Service Restart`) close frame at a frame boundary before exiting, without appending a duplicate close frame if the Space already sent one.

A Space refuses to start when `min_reader_version` is newer than its build's version, and the refusal names both versions. An older build refuses a record whose `min_reader_version` moved past it, so a downgrade needs the Operator's own backup.

Adding a Presentation Event kind changes no table, so neither version changes.

A Space makes no backup of its home before it migrates. [Storage](#storage) covers what a backup holds.

## Events

An Event has a kind, a version, an author, and data. A kind belongs to the Kernel, which declares the schema of its data, and Neha rejects data that does not match it.

An installed Plugin declares no kind. [Plugin](../plugin/design.md#record) states what one can write.

A reader keeps every Event. A kind it does not know that decides who can read or act makes it stop and ask for an upgrade.

A caller that names no Presentation kinds reads every kind its protocol version already carries; a later Presentation kind reaches only a caller that names it.

A caller that does not name a later kind receives no frame for it, and its cursor advances past it, so the new kind does not break a same-major client. The memory, compaction, and plan kinds change no right to read, write, act, or approve.

A skipped kind never advances a cursor past an Event before it: a later Event that arrives first is read through the record in order. A command publishes the Events it wrote in record order.

A caller names the capability that admits a later kind, as [the Command surface](#the-command-surface) states.

A capable caller still receives only the Events its account can see.

## User Events

The record holds these kinds for a User's role:

| Kind | What it records |
| --- | --- |
| `neha.user.updated` | The User and the role it now holds |
| `neha.user.transferred` | The User who receives the Space |

Each is an Authority Event, so a reader that does not know one stops and asks for an upgrade.

A role change names an Admin or Member role, never the Space Owner. The Space Owner authors a role change and a transfer; a transfer makes the receiving User the Space Owner and the transferring User an Admin.

The record also holds `neha.user.in_flight_mode`, the User and how that User's Messages behave while a Bot's Run works. It is a Presentation Event authored by the User it names, and it covers that User alone.

The record also holds `neha.user.approval_mode`, the User and how often that User's Bots ask before acting: `standard`, `never_ask`, or `auto`. It is a Presentation Event authored by the User it names, and it covers that User alone.

## Invitation Events

The record holds one kind for a change to the Space invitations the Space offers:

| Kind | What it records |
| --- | --- |
| `neha.invitation.changed` | That the pending Space invitations changed: one was made or revoked |

The Event is a Presentation Event and carries no Space invitation, digest, or secret. Space invitations live in the Control Plane, and the Event only tells an authorized client to read the pending Space invitations again.

A reader that does not know the kind skips it, as it skips any Presentation Event, so an older client still reads the record.

## Approval Events

The record holds these kinds for Approvals and Approval rules:

| Kind | What it records |
| --- | --- |
| `neha.run.reply` | A step's reply: its content, calls, usage, and the steered Messages it consumed |
| `neha.run.steered` | A User Message that joined the Bot's one working Run for the Conversation and Acting User |
| `neha.approval.requested` | The Computer when the action runs on one and otherwise the MCP server, the call's index, the action, its arguments, the summary, the reason, the Approval rule that asked when one did, whether an ambiguous form raised it, the lasting scope, the cautions the Space names, and the Auto review sentence when one raised it |
| `neha.approval.decided` | The answer, and the Approval rule a lasting answer added |
| `neha.rule.added` | A lasting Ask rule or Allow rule |
| `neha.rule.removed` | A lasting Approval rule removed |

An Approval from a genuine Ask rule or a first use has `ambiguous` false, and a genuine Ask rule names the Approval rule that asked; an ambiguous form has `ambiguous` true and an empty `rule`.

Each is an Authority Event, so a reader that does not know one stops and asks for an upgrade.

A `neha.run.steered` Event is authored by the User it came from. Its Run exists, is still working, and acts for that User, and the Message belongs to the Run's Conversation. A reply's `consumed_steers` names exactly the steered Messages its request read, so a replay rebuilds the same input and a Message that raced the request stays for the next step.

## Bot Events

The record holds these kinds for a Bot:

| Kind | What it records |
| --- | --- |
| `neha.bot.created` | The Bot, its owner, its name, its Computer, its Chat, and its optional instructions |
| `neha.bot.moved` | The Bot and the Computer it moved from and to |
| `neha.bot.updated` | A change to the Bot's file access, its Model, thinking level, or instructions |
| `neha.bot.renamed` | The Bot and the name its owner gave it |

An owner renames a Bot with a `bot_update` that names the new name. The Space records the rename as its own `neha.bot.renamed` Event, which is a Presentation Event: a reader that does not know the kind skips it and shows the Bot under its earlier name.

A rename changes no authority, so the Bot's owner, its access, and its Approval rules stay as they were.

A `bot_update` that clears the Bot's Model, thinking level, or instructions records the clear on the same `neha.bot.updated` Event; a replay leaves the field empty. A record written before that flag replays as no clear. The Space refuses a clear and a choice for the same field together, so no Event holds both.

## Memory Events

The record holds these kinds for a Bot's memory:

| Kind | What it records |
| --- | --- |
| `neha.memory.added` | The entry: its id, Bot, kind, scope, author, source, text, and `replaces: [id]`, the entries it replaces |
| `neha.memory.removed` | The entry's id |
| `neha.memory.answered` | The run, step, call, and the answer a memory tool gave |

The `replaces` list names every entry the write replaces, so a replay applies the whole write or none.

For each memory tool result the Bot receives, the Space records the exact answer, including a no-op, a refusal, or an error. The answer is appended in the same commit as the entry changes the call makes, or alone when the call changes no Memory entry. A replay takes the recorded answer and does not run the memory call again.

Each memory kind is a Presentation Event: a reader that does not know the kind skips it and asks for no upgrade.

A `neha.memory.added` Event and a `neha.memory.answered` Event are authored by the Bot, with the Acting User. A `neha.memory.removed` Event is authored by the User who removes the entry; the Bot authors it, acting for that User, when it removes a `note`.

A memory Event goes only to its author or Acting User, so the owner never receives a `user` entry's text.

The owner reads an entry's metadata through the Command surface.

## Vault Events

The record holds these kinds for the Vault and a Credential request:

| Kind | Author | What it records |
| --- | --- | --- |
| `neha.vault.requested` | Bot, acting | The request: its id, run, step, index, and call; the Chat, Bot, and Acting User; the kind, name, label, and purpose; the template, custom schema, and non-secret defaults; and the entry it replaces |
| `neha.vault.saved` | User | The entry: its id, owner, kind, name, label, and hint; its template or custom schema; its non-secret values; the Bots that MAY use it; the sealed generation that holds its value; the request it answers; the entry it replaces; and the Run that limits a one-off entry |
| `neha.vault.updated` | User | The entry: its id and owner, its label, hint, non-secret values, and Bots; `value_replaced`, whether the same command replaced its value; and the new sealed generation when it did, absent for a metadata edit |
| `neha.vault.request_granted` | User | The request, Run, entry, and Bot of a reuse grant, and whether the grant outlives the Run |
| `neha.vault.answered` | Bot, acting | The run, step, and call, and the answer a Vault tool gave |
| `neha.vault.declined` | User | The request, its run, and the User who declined |
| `neha.vault.removed` | User, or Bot acting | The entry's id |
| `neha.vault.used` | Bot, acting | The entry, the Bot, and the Computer of one action that carried the value |

The request, save, and update kinds are version 2, and their version 2 fields are the template, custom schema, non-secret defaults or values, and the one-off Run. A version-1 record carries none of those fields.

The kinds are Presentation Events, and a caller reads them by declaring a capability that [the Command surface](#the-command-surface) defines. `vault_update` admits `neha.vault.updated`, `vault_structured` admits `neha.vault.request_granted`, and `vault` admits the other six kinds.

A caller that declares only `vault` receives `neha.vault.saved` without the sealed generation reference, because that reference belongs to `vault_update`. A caller that also declares `vault_update` receives it, and the record keeps it.

A Vault Event goes only to its author or Acting User, as [Event visibility](#event-visibility) states. No Event carries a Vault value: the record holds the entry's metadata alone.

The Vault listing carries each existing entry's last use, derived from the latest `neha.vault.used` Event for it. The use is projection state, replayed from the record, and it is not an Event of its own.

A removed entry drops its use, and a replaced value keeps it. `vault_list` answers `last_used` as null when no use exists, otherwise as `{at, bot, bot_name}`, where `at` is the Event's timestamp and `bot_name` is that Bot's current name or null. The object holds no value, Computer, or generation.

A one-off entry appears in no Vault listing, and the transaction that finishes its Run removes its value and grant.

## Chat Events

The record holds this kind for a compacted conversation:

| Kind | What it records |
| --- | --- |
| `neha.chat.compacted` | The Chat or Group, optional Thread Root, `up_to_seq`, the summary text, and the Bot that wrote it |

It is a Presentation Event: a reader that does not know the kind skips it and asks for no upgrade.

The Event is authored by the Bot with the Acting User.

The Event marks the span up to `up_to_seq` as compacted, where `up_to_seq` is the sequence of the last Message the summary includes. The record keeps every original Message.

A Chat or Thread read still returns an array of Messages. The Message at `up_to_seq` carries an optional `compacted` field that defaults to false and is true only there.

That Message also carries `compacted_summary`, the summary text the Model reads in place of the span. A reader that knows neither field ignores them and still reads every original Message; no extra read command is needed.

Each Chat or Group Thread and Bot has zero or one current boundary. A new boundary's `up_to_seq` is greater than the current one's, the projection uses the latest boundary, and the record keeps every compaction Event.

A full read, a reload, and a live update show the one mark after the current boundary Message. A read that starts after `up_to_seq` has no boundary Message in its page, so the page carries no mark.

## Group Events

| Kind | What it records |
| --- | --- |
| `neha.group.created` | The Group, its Group Owner, and its name |
| `neha.group.grant_set` | The Group, principal, and role |
| `neha.group.grant_revoked` | The Group and principal |
| `neha.group.bot_subscription_set` | The Group, Bot, and subscription |
| `neha.group.member_added` | A User or Bot member and the User who added it |
| `neha.group.member_removed` | A User or Bot member and the User who removed it |
| `neha.group.deleted` | The Group, deleting owner, former member ids, and `was_public` |

Each is an Authority Event because it changes who MAY read or act. A Group is rebuilt from its Grant Events and holds no second authoritative membership table.

Replay treats `neha.group.member_added` and `neha.group.member_removed` as historical Post Grant changes. New writes use Grant Events.

## Message admission

A send writes the new Message and its Run places in one transaction. It records no end for an existing Run. A crash leaves either the old state or the complete new request.

The send takes the Bot's gate and reads the active Runs before it records the new place. Existing Runs continue their own work.

A User's preference, or the send's own override, chooses how the Message behaves while its Bot's Run works. In `steer`, the default, the Message joins the Bot's one working Run for the same Conversation, Thread, and Acting User at its next step.

A Run whose approval was allowed or denied while another Run works is `Running` without being the working Run, so the pump's own working-Run marker, not the status alone, names the steer target. A Message that finds no such target queues a Run behind the Bot's active Runs.

A Working Directory, another Conversation, another Thread, another Acting User, or a Waiting Run queues too.

A quiet Watcher check posts nothing and takes no steer: a Message in its Conversation queues instead.

## Event visibility

Realtime Events and snapshots go only to the User whose account is the Event's author or Acting User. Space-level Events (`neha.user.joined`, `neha.user.updated`, `neha.user.transferred`, `neha.provider.added`, `neha.provider.models_updated`) go to every account, except Personal Provider Events (`owner` set), which go only to that owner.

Group Messages, Files, and Approval projections go to Users with effective Group `Read`. Group Grant Events also reach the User they affect, so that client can read full history or clear the Group.

Run and Action Events keep the acting-User boundary. A Group reader receives no Run diagnostics, Action output, screenshot, or Action image for another User's Run.

Every Group reader receives the same complete Approval projection. The record and projection carry no Vault value.

A public `neha.group.deleted` reaches every signed-in User when `was_public` is true. A private deletion reaches only the former members named by the Event.

A `neha.invitation.changed` Event goes only to the Space Owner and the Admins, the accounts that can read the pending Space invitations. An Event the account cannot see still advances its cursor.

A `neha.chat.compacted` frame goes to every User who reads its Chat or Group Thread, because the compacted span belongs to that Conversation.

## Projections

A projection is built from the record and can be built again from it. Building a projection runs no tool and sends no message.

## Chat state

The Space projects one state for each Chat: working, waiting, failed, or idle. The projection reads the Chat's run and approval Events and nothing else, and a restart replays it to the same state.

A queued, running, or resumed run projects working, and a run that waits for an Approval or an answer projects waiting. A run that ended in failure projects failed, and that state stays until the next run for the Chat starts. A Chat whose record holds no such run projects idle, including a record written before the projection existed.

The projection names one `active_run`: the waiting run when one waits, otherwise the working run with the earliest sequence, and none when the state is failed or idle. None does not mean idle, because a failed state also names no active run.

The view also carries the followed run's plan progress, `done` and `total`, when the run holds a plan. A view with no plan, a Chat that follows no run, or a plan the Bot cleared names no progress.

An old `ChatView` with no `status` reads as idle, and with no `active_run` reads as null. Replaying the record builds the same projection from the run and approval Events: a `RunStarted` with no end in the record reads as working, and several waiting runs name the one with the earliest sequence.

A client reads the state from a snapshot and follows the live Events from the snapshot's cursor, and every frame carries the shape that client's handshake reads. When the client's cursor reaches the snapshot's, the state it holds equals the state the projection gives.

## Secrets

The Vault, Provider keys, MCP credentials, VAPID keys, and Worker tokens use AES-256-GCM under one per-Space master key. No process-wide key exists, and `NEHA_MASTER_KEY` is not read. In Local and Standalone deployments without a KEK, each Space keeps its master key in its own `secrets/master.key` with mode 0600.

A Standalone deployment MAY use a deployment key-encryption key (KEK). A Cluster deployment MUST use one.

The built-in providers read `NEHA_KEK` as 32-byte base64url or hex, or `NEHA_KEK_FILE` as a raw 32-byte owner-only file. A Local deployment ignores both settings.

The Space seals each per-Space master key into `space_master_keys` under the KEK. The ciphertext is `nonce || ciphertext || tag`, and its associated data is `b"neha/master-key/v1\0" + space_scope`.

`space_scope` is the same persistent identity used by `space_secrets`. A multi-Space deployment MUST NOT share one master key across two Spaces.

On the first KEK start, the Space seals its existing `secrets/master.key` unchanged. If no key exists and the Space has no encrypted state, the Space generates a new 32-byte master key.

An existing `space_master_keys` row is authoritative; the Space does not replace it from a file. Concurrent first opens MUST converge on one row.

A Vault value lives in the `vault_values` table as `nonce || ciphertext || tag`. Its associated data is `b"neha/vault/v1\0" + entry + b"\0" + owner + b"\0" + sealed`, so a row copied under another entry, owner, or generation cannot be opened.

The value row and the Event that names it commit in one atomic transaction. A replacement upserts the same entry with its new owner, generation, and ciphertext; a removal deletes the row. A failed transaction leaves neither the Event nor the value change.

Readers query only needed entries and require the row's owner and generation to match the projection. A missing or unreadable row needs attention; no older value is substituted. A start performs no Vault sweep: `secrets/vault-*.key` stays in place and is reported once so affected entries can be refilled.

A start imports any legacy Provider, MCP, VAPID, and Worker files and `state/push.json` into the database. The import is idempotent, keeps existing database rows, and removes each legacy file after the complete import commits. It keeps `secrets/master.key`.

Each `space_secrets` row seals Provider keys, MCP credentials, VAPID keys, or Worker tokens with `b"neha/secret/v1\0" + space_scope + b"\0" + name` as its associated data, preventing cross-Space or cross-entry substitution. `space_scope` is the persistent per-Space identity in `meta`; a hosted Space uses its real `space_id` when that identity is first created.

Each `space_secrets` row tied to a Record Event (`provider:*`, `mcp:*`, and `worker:*` deletions) commits and rolls back in one atomic transaction with its Event, matching `vault_values`. An idempotent replay skips the secret write, and a failed transaction leaves neither change.

Space quota and default-model policy mutations (`space_quota_policy` and `space_member_quotas`) commit and roll back atomically with their Events or recorded command result per Law 10.

## Who can read the record

A Space reads its record in clear. The Operator of a Space can read the record and what passes through it from a Local Computer.

### PostgreSQL expand and contract

Let N be the build's Space schema version and H be its Host schema version. The Operator runs `neha migrate-schema --expand` before starting an image that needs the expanded objects.

Expand MUST add only backward-compatible objects. It MUST leave each physical schema version unchanged.

Expand MUST preserve every global and per-Space minimum reader version. It MUST apply forced row-level security and configured role grants to every Space table.

For Space schema 40, expand MUST accept Space versions 38 through 40 and Host versions 10 through 12, installing any missing schema 37, schema 38, schema 40, and Host schema 11 and 12 objects.

Expand MUST preserve existing Spaces, rows, and any pre-contract retired Space tables (`space_snapshots` and the 7 retired Space-local identity tables) with forced row-level security and runtime grants until contract.

Expand MUST install the owner-owned `neha_purge_space_events` guard and grant its EXECUTE to the configured runtime role, but MUST NOT revoke the runtime role's direct `UPDATE` or `DELETE` on `events`. A real N-1 binary keeps purging an expired Space by direct `DELETE` during the mixed rollout.

| Space state | Schema 40 startup | Schema 39 rollback |
| --- | --- | --- |
| 38/38 with schema 37, 38, and 40 objects | Accept | Accept |
| 39/39 with schema 37, 38, and 40 objects | Accept | Accept |
| 40/40 with schema 37, 38, and 40 objects | Accept | Refuse as too new |

A schema 40 binary MUST refuse a supported physical baseline that lacks schema 37 objects, schema 38 objects, schema 40 objects, or required projection columns. The refusal MUST name `migrate-schema --expand`. A baseline older than Space 38 or Host 10 MUST be refused without an implicit rebaseline.

After schema 40 expand, a schema 39 binary MUST remain able to start on 38/38 or 39/39. It MUST refuse 40/40 as too new.

Space and Host minimum reader versions MUST advance independently during `--contract`:

| Dimension | Expanded state | Contract state |
| --- | --- | --- |
| Space | `version = 38` or `39`, matching `min_reader_version` | `version = 40`, `min_reader_version = 40` |
| Host | `version = 10` or `11`, matching `min_reader_version` | `version = 12`, `min_reader_version = 12` |

A Space-only upgrade MUST NOT require the Host to be below its target. A Host-only upgrade MUST NOT require the Space to be below its target.

Each Space's `meta.min_reader_version` MUST match the global Space minimum after contract. The N binary MUST accept an expanded N-1 physical Space baseline. After a Space expand, the real N-1 binary MUST keep its exact-version startup gate and remain able to restart during the mixed rollout.

Contract MUST accept each dimension only in a supported expanded or contracted state with all schema 37, schema 38, schema 40, and Host schema 11 and 12 objects present. It MUST refuse an older physical version, missing expanded objects, or any other minimum reader version. That refusal MUST name `migrate-schema --expand`.

Contract that advances an expanded dimension MUST refuse while an active N-1 Space Pod heartbeats. Host Pods do not register in `cluster_nodes`, so the Operator MUST complete the Host rollout before contract.

After the gate passes, contract MUST revoke the runtime role's direct `UPDATE` and `DELETE` on `events`, leaving the guard as the only event-deletion path.

An N-1 binary shares the expanded physical version, so expand, startup, and a repeated expand MUST NOT treat the physical version or the guard's existence as proof that the event ACL was finalized. Finalization MUST be recorded by a durable marker that only a fresh baseline or contract sets.

Contract MUST refuse when `NEHA_PG_RUNTIME_ROLE` is missing rather than advance a rollout that still lets the runtime role mutate `events`.

After the checks pass, contract MUST drop the 7 retired Space-local identity tables (`tokens`, `sessions`, `device_logins`, `invitations`, `invitation_notices`, `authenticators`, `passkeys`) and any lingering transitional `space_snapshots` table, then advance each expanded dimension and minimum reader version to its target. If both dimensions are already at their targets, contract MUST drop any remaining retired tables and succeed idempotently.

A real N-1 binary started after contract MUST be refused as too new. Expand and contract MUST remain separate transactions. Space expand MUST NOT remove an old column or table.

## Gaps

- Version negotiation covers only the shipped window: a Space accepts `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION` and echoes the caller's version. Arbitrary or forward negotiation does not exist; a caller outside the window, including one release behind while it is closed, receives the upgrade refusal.
- `host_config` is not implemented. Hosting reads its pairwise subject key from `host/host.key` or the `NEHA_HOST_KEY` Secret.
