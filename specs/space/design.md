# Space

[product.md](product.md) states observable Space behavior. This page states listener, policy, Command surface, storage, schema, Event, and secret invariants; [cluster/design.md](cluster/design.md) owns multi-node leasing, routing, failover, expand-and-contract, and offline migration.

## Authority

Owned by space. Every context depends on a Space for its Record. The Control Plane (`neha-host`) sits strictly above `neha-space`, owning Accounts, Sessions, invitations, Space directory, Deployment Providers, and credits; `neha-space` has no dependency on `neha-host` or `neha-gateway`.

## Laws

1. The Space is the only writer of the Record, keeps it in one database, and never mutates a committed Event.
2. A reader skips an unknown Event only when its kind affects presentation alone; an unknown Authority Event requires an upgrade.
3. A listener beyond the Space's own machine requires TLS or a trusted TLS proxy, and refuses to start without either.
4. The Space validates `Host` and `Origin` before authenticating any request; bearer-token requests skip only the `Origin` check.
5. The GUI and CLI use the Command surface, with File bytes over HTTP. A Bot's built-in loop runs in-process inside the Space, and shell helpers call `/api/bot/*` with a Run token.
6. A caller and Space agree on a protocol version before the first command, and every command executes at most once regardless of retries.
7. A command, its Events, and any queued Run or secret mutation commit atomically or not at all; a Run-queueing command settles when queued.
8. Every Space uses its own master key; no process-wide master key exists.

## The listener

- **Origins**: a Local Space binds loopback behind its `.localhost` origin, plus one optional external HTTPS origin in `SingleOrigin`. Hosted Spaces listen behind their Deployment's TLS edge in `SingleOrigin` (sharing `/api/host/*` and one cookie) or `Subdomain` (`<address>.<domain>`).
- **Trusted proxies**: the Space reads forwarded client IPs only from the last `X-Forwarded-For` entry of an explicit `NEHA_TRUSTED_PROXIES` peer (IP, CIDR, or authenticated identity). Loopback peers and Workers are never implicitly trusted proxies, and untrusted peers count sign-in limits by direct IP.
- **Cluster Gateway auth**: Cluster `NEHA_TRUSTED_PROXIES` MUST contain IPs or CIDRs only (never Pod DNS) and refuses startup without valid `NEHA_GATEWAY_SECRET`. Header `X-Neha-Gateway-Signature: t=<unix-seconds>,v=<hex-hmac-sha256>` signs `<method> <request-target>\n<t>\n<host>` within 30 seconds of Space clock.
- **Signed proxy gate**: when `NEHA_GATEWAY_SECRET` is set, forwarded IPs and `/internal/*` require both a trusted CIDR and a valid signature with no loopback exception.
- **Internal routes and idle timeout**: only Cluster deployments serve `/internal` and `/internal/*`; Local and Standalone answer `404` for the whole tree so sandboxed Bots cannot call control routes. Cluster TLS edges and Gateways MUST set WebSocket idle timeout to at least 300 seconds.

### Dual origin

A Local `SingleOrigin` Space MAY serve one canonical HTTPS external origin (`--domain <host>` or `NEHA_PUBLIC_URL`) via a User TLS proxy that terminates TLS and preserves `Host`. The origin MUST omit path, query, fragment, and credentials and differ from `http://neha-<hash>.localhost:<port>` (else startup fails); `Subdomain` MUST NOT set one.

| Request `Host` | Resolved origin | Response |
| --- | --- | --- |
| Loopback browser origin | `LocalLoopback` | Serves pages and APIs with `neha_host` cookie and no HSTS |
| Configured external origin | `ExternalHttps` | Serves pages and APIs with `__Host-neha_host` (`HttpOnly`, `Secure`, `SameSite=Strict`) and HSTS |
| `127.0.0.1`, `localhost`, or `[::1]` | `LocalAlias` | Redirects browser navigations with `307` to loopback origin preserving path and query; sets and reads no cookie |
| Any other or missing `Host` | None | Refused before authentication |

- **Origin, CSP, and cookies**: browser `Origin` MUST match the resolved origin (else `403`; top-level navigations MAY omit it and bearer tokens skip it). CSP `connect-src` names only the resolved origin and its `ws`/`wss` form, and cookies MUST NOT cross origins.
- **Passkeys and local tickets**: passkey RP ID uses the resolved origin's host. The Local Computer ticket endpoint answers only direct unforwarded loopback requests on local authority and refuses external-origin requests even via a same-host proxy.

## The deployment policy

`DeploymentPlan` parses and validates immutable startup configuration once: topology, `DeploymentPolicy`, proxy auth, File store, database plan, preloaded KEK, Worker plan, container flag, passivation window, and Gateway URL.

`SpacePlacement` makes impossible `(DeploymentMode, Role)` states unrepresentable: `InProcess` handles Local and Standalone (always `Role::All`, optionally sharing one PostgreSQL `ClusterNode`). `Cluster { role, node }` isolates stateless `Role::Host` with no lease node or Space runtime.

| `DeploymentPolicy` field | Contract |
| --- | --- |
| `ux_mode` | `single` hides Your Spaces and multi-Space Operator controls (Hosted `single` exposes single-Space `/admin`; Local hides `/admin`); `multi` shows all |
| `address_mode` | `SingleOrigin { default_address }` or `Subdomain { domain }` |
| `security.require_email` | True for Hosted Deployments; false for Local |
| `security.allow_stdio_mcp` | Local allows host-native sandbox; non-containerized Standalone allows only without Supervisor; `NEHA_CONTAINERIZED=1`, multi-Space, and Cluster refuse unconditionally |
| `security.allow_private_endpoints` | Defaults true for Local and single-Space, false for multi-Space; overridable via `NEHA_ALLOW_PRIVATE_ENDPOINTS` |
| `security.outbound_proxy` | Optional `NEHA_OUTBOUND_PROXY` HTTP(S) proxy for tenant outbound calls; delegates filtering while Operator Deployment Providers and internal pools stay direct |
| `security.outbound_allowlist` | Optional `NEHA_OUTBOUND_ALLOWLIST` (CIDRs, IPs, hostnames, `*.suffix`) when no proxy is set; non-empty narrows `allow_private_endpoints` to false unless overridden |
| `security.allow_process_master_key` | Always false |
| `max_spaces` | Maximum Spaces in the Deployment; `single` admits only `default` |

## The Command surface

One Rust definition generates Space and client wire types. The Control Plane owns Account, auth, Session, password, invitation, and device-code routes under `/api/host/*`. Spaces delegate Members and Invitations via `/api/space/*`, expose no sign-in or legacy identity commands, and keep only `user_set_role` and `user_transfer`.

- **`GET /api/space/bootstrap`**: served unauthenticated behind `Host`/`Origin` checks with `Cache-Control: no-store`, carrying only `ux_mode`, `address_mode`, `deployment_mode`, `root_origin`, and optional `allow_private_endpoints` (`false` when disallowed; never Space or Account data). `SingleOrigin` returns the resolved request origin; `Subdomain` queries the Control Plane session authority (`503` if unavailable).
- **Idempotency and admission**: commands carry caller id, scope, and parameters, returning the original result or conflict on retry while reporting accepted, committed, and confirmed stages separately. Message sends take the Bot gate, write Message and Run atomically without ending active Runs, and settle on queue (legacy `settles_command = true` settles on Run end).
- **In-flight steering**: `steer` (default) joins the Bot's working Run (by pump working-Run marker, not `Running` status alone) for the same Conversation, Thread, and Acting User at its next Step. Working Directories, Waiting Runs, quiet Watchers, or other targets queue instead.
- **`attention_list`**: read-only live derivation with no persisted state, ordered by `(created_at ASC, id ASC)` (UUIDv7 timestamp). Losing access or `Post` role, answering, skipping, expiring, or ending the Run prunes the item immediately.

| Attention `kind` | Waiting condition | Authorized reader |
| --- | --- | --- |
| `approval` | Unanswered, unexpired Approval | Acting User in Chat; any `Post` Group member (projected for non-acting Users); Space management Approvals restrict to Acting User or Bot owner |
| `question` | Open, unexpired, undecided Question | Acting User in Chat; any `Post` Group member |
| `credential` | Unanswered, unexpired Credential request | Strictly Acting User, even in a Group |
| `takeover` | Control request not answered `Not now` | Strictly Acting User |

### Versions

- **Protocol window**: callers MUST speak `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION` (closed at `30..=30`); refusals name the window before command decoding. `ServerFrame::Hello.version` echoes the caller's version, and readers MUST ignore unknown additive fields.
- **Enum and removal compatibility**: new variants of closed server-sent enums (`ServerFrame`, `ErrorCode`, `EventKind`, `DispatchTarget`, `HostFrame`, `ApprovalMode`, `ApprovalReason`, `RunStatus`, `UsageCallKind`) MUST be gated by a caller capability. Field removals or meaning changes keep the old form for one release before raising `MIN_PROTOCOL_VERSION`.
- **Capability gating**: missing optional capabilities fail only that command; missing security or authority capabilities close the connection naming the upgrade.
- **Published capabilities**: Presentation capabilities admit fixed kinds (`memory`, `compaction`, `plan`, `package_report`, `vault`, `vault_update`, `vault_structured`, `screen`, `in_flight_mode`, `approval_mode`). Payload capabilities gate additive fields (`thinking`, `model_metadata`, `model_metadata_fields`, `model_pricing`), and stream capabilities negotiate `subscribe_tail` (Space) and `cursor_expiry` (caller).
- **Security gates**: enabling full access requires the Space's consent version; `--cwd` requires its write-authorization marker.

### Streams

Clients resume from a cursor or send `Subscribe { tail: true }`, which subscribes live before reading `last_seq` and sends an empty `Snapshot` at `last_seq`. Catch-up and lagged live queues share a 2,000-Event window (`2,001` is expired; unbounded catch-up never starts).

| Condition | Space response |
| --- | --- |
| `tail: true` (overrides `cursor`) | Empty `Snapshot` at `last_seq`, then live Events |
| Cursor gap ≤ 2,000 | Bounded catch-up `Snapshot` pages, then live Events |
| Cursor gap > 2,000 with `cursor_expiry` | `Error` (`CursorExpired`, no id); socket stays open for new `Subscribe` |
| Cursor gap > 2,000 without `cursor_expiry` | Empty `Snapshot` at `last_seq`, then live Events |
| Cursor after `last_seq` | Empty `Snapshot` at `last_seq`, then live Events |

### Pairing

Machine pairing polls a bounded pending/per-source queue (refusing when full) and assigns the approved Computer to the approving User under the machine's name. The Space publishes the Computer only after its token commits (reconciling crashes on next start), and the local ticket route answers only direct unforwarded loopback requests.

## Storage

On-disk Deployments place Control Plane state in `$NEHA_HOME/host/` and each Space in `$NEHA_HOME/spaces/<space_id>/` (refusing flat single-Space homes). Storage is one backend seam: SQLite default for Local and Standalone, or PostgreSQL (optional for Standalone, mandatory for Cluster, scoping rows by `space_id` with per-Space pool limits).

- **Cluster startup and locks**: Cluster startup refuses SQLite, local File stores, or missing KEK. SQLite holds `<home>/space.lock`; PostgreSQL enforces single-writer leases ([cluster/design.md](cluster/design.md#single-writer-ownership-and-fencing)), and background singletons MUST use DB lease rows or `pg_try_advisory_xact_lock` (never session advisory locks).
- **File store**: stores deduplicated content-hashed objects in a local directory or S3 prefix (mandatory S3 in Cluster, optional SSE-KMS). Multi-Space resolves `NEHA_STORAGE_*`, `host/config.toml`, Deployment `config.toml`, then local default, writing each Space under disjoint `<base>/spaces/<space_id>/`.
- **File durability and purge**: File bytes commit before any Record Event names them, and active Space stores are append-only. Startup refuses bad store credentials/config while tolerating unreachable stores; Deleted Space purge deletes objects idempotently only after Record deletion, keeping the Hosting row on failure.
- **Auto review config**: `<home>/config.toml` `[approvals]` MAY set `review_model` and `review_timeout` (1–30s, default 10s). Unresolvable models fall back to Standard rules; unknown keys or invalid values refuse startup.
- **Stateless Cluster Pods**: durable auxiliary state lives in PostgreSQL or the File store (`push_subscriptions`, `space_secrets`, `channel_*`, Cluster auth tables, Plugin archives, Control Plane tables). Only ephemeral scratch and catalog caches stay in memory or container tmpfs.

### Entity and projection tables

- **Read-model boundary**: `space_entities` (versioned entity DTOs) and projection tables (`proj_messages`, `proj_file_scopes`, `proj_message_cursors`, `proj_runs`, and peers) are rebuildable read models, never a second authority for `events`. Building a projection runs no tool and sends no message.
- **Trust manifest**: the projection trust marker MUST certify every projection table. Any database whose marker predates a required table MUST replay from seq 0 and rebuild before certifying.
- **Portability**: SQLite keeps standard rowids and portable column types (`TEXT`, `BIGINT`, `INTEGER`, `BYTEA`). PostgreSQL prefixes every primary key and index with `space_id`.
- **Search**: SQLite builds `proj_messages_fts` (`trigram case_sensitive 1`; shadow tables excluded from business tables). PostgreSQL creates no FTS table (deferred `space_id`-prefixed `btree_gin`/`pg_trgm`, never text-only GIN) and keeps `LIKE ESCAPE '\'` exact.

## Schema version

Databases store `schema_version` (`user_version` in SQLite) and `min_reader_version` inside the database; Presentation Events change neither, and Spaces make no automatic pre-migration backup.

- **SQLite**: migrates in place in one transaction. Startup refuses `user_version > build` first, then `min_reader_version > build` (naming both versions); downgrading requires a backup.
- **PostgreSQL**: fresh installs initialize directly from the current baseline without replaying SQLite migrations or creating retired Space-local identity tables or `space_snapshots`. Cluster Pods MUST NOT run destructive boot migrations and follow [PostgreSQL expand and contract](cluster/design.md#postgresql-expand-and-contract).

## Events

Every Event has a Kernel-owned kind, version, author, and validated payload (Plugins declare no kinds). Unknown Authority Events halt readers for upgrade; later Presentation Events reach only capable callers while advancing skipped cursors in strict Record order.

- **Bot and Approval Authority kinds**: Bot create, move, and update use mutually exclusive set/clear flags (`neha.bot.renamed` is Presentation). `neha.run.steered` pairs with `consumed_steers` for exact replay, and ambiguous Approvals leave `rule` empty.
- **Group and Invitation kinds**: Group Grants are sole Group authority (legacy `member_added` and `member_removed` replay as Post Grants). Presentation `neha.invitation.changed` carries no secret or digest and triggers an invitation reload.

### User Events

`neha.user.updated` (Admin/Member roles only) and `neha.user.transferred` (recipient becomes Space Owner, previous becomes Admin) are Space Owner-authored Authority Events. `neha.user.in_flight_mode` and `neha.user.approval_mode` (`standard`, `never_ask`, `auto`) are self-authored Presentation Events.

### Memory Events

`neha.memory.added` (atomic `replaces` list), `neha.memory.removed`, and `neha.memory.answered` (exact tool output committed atomically for deterministic replay) are Presentation Events restricted to author or Acting User.

### Vault Events

Version-2 Vault kinds (`requested`, `saved`, `updated`, `request_granted`, `answered`, `declined`, `removed`, `used`) are Presentation Events gated by `vault`, `vault_update` (adds sealed generation ref), and `vault_structured` (schema fields and reuse grants). No Event carries secret values; `last_used` (`{at, bot, bot_name}` or null) is projected, and one-off entries stay unlisted and clean up on Run completion.

### Chat Events

`neha.chat.compacted` is a Presentation Event recording a monotonic `up_to_seq` per Conversation/Thread and Bot while preserving all original Messages. Reads annotate only the current boundary Message with `compacted` and `compacted_summary`.

## Event visibility

- **Default and Space scope**: Events reach only their author or Acting User, and hidden Events still advance cursors. Space-level Events (`neha.user.*`, Space `neha.provider.*`) reach all Accounts; Personal Provider Events (`owner` set) reach their owner only; `neha.invitation.changed` reaches Space Owner and Admins only.
- **Groups and compaction**: Group Messages, Files, and complete Approval projections reach effective Group `Read` Users, and Group Grant Events also reach the affected User. Public `neha.group.deleted` (`was_public`) reaches all signed-in Users while private deletion reaches former members only; `neha.chat.compacted` reaches every Conversation reader.
- **Run and secret isolation**: Run diagnostics, Action outputs, screenshots, and Action images stay within the Acting User boundary, and no Event or projection carries Vault values.

## Chat state

The Space projects one state per Chat strictly from Run and Approval Events, replaying identically on restart and converging identically when clients follow Events from a snapshot cursor.

```mermaid
stateDiagram-v2
    [*] --> idle
    idle --> working: Run queued or started
    working --> waiting: Approval or Question open
    waiting --> working: Resolved and resumed
    working --> failed: Run failed
    waiting --> failed: Run failed or expired
    failed --> working: Next Run starts
    working --> idle: Run completed
```

- **Active Run and plan progress**: `active_run` is the earliest-sequence waiting Run if any, else the earliest-sequence working Run, else null (so `failed` also has null `active_run`). `ChatView` adds optional `done`/`total` plan progress when a followed Run holds a Plan, and legacy views default to `idle`/null.

## Secrets

- **Per-Space master key**: Vault values, Provider keys, MCP credentials, VAPID keys, Worker tokens, and SSH credentials use AES-256-GCM under one per-Space master key (`NEHA_MASTER_KEY` is never read). Local and non-KEK Standalone keep it in `secrets/master.key` (`0600`).
- **KEK sealing**: optional in Standalone, mandatory in Cluster (`NEHA_KEK` 32B base64url/hex or `NEHA_KEK_FILE` 32B owner-only; ignored in Local). The Space seals the master key into `space_master_keys` (`nonce || ciphertext || tag`, AAD `b"neha/master-key/v1\0" + space_scope`).
- **KEK initialization**: first KEK start seals an existing `secrets/master.key` unchanged, or generates a 32B key if no encrypted state exists. Existing `space_master_keys` rows are authoritative, and concurrent first opens converge on one row.
- **Vault ciphertext**: `vault_values` uses AAD `b"neha/vault/v1\0" + entry + b"\0" + owner + b"\0" + sealed` and verifies matching owner and generation. Missing or corrupt rows never fall back to older values, and legacy `secrets/vault-*.key` files are reported once.
- **Space secrets**: `space_secrets` uses AAD `b"neha/secret/v1\0" + space_scope + b"\0" + name` (persistent `meta` identity, initialized to `space_id` in Hosted). Startup imports legacy secret and push files idempotently while keeping `secrets/master.key`.
- **Atomic commits**: `vault_values`, Event-tied `space_secrets` (`provider:*`, `mcp:*`, `worker:*` deletes), and Space quota/default-model mutations commit and roll back atomically with their Events or command results. Idempotent replays skip secret writes.

## Gaps

- Protocol version negotiation admits only the closed window `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION`; forward negotiation is not implemented.
- `host_config` is not implemented; Hosting reads its pairwise subject key from `host/host.key` or `NEHA_HOST_KEY`.
