# Space

[product.md](product.md) states observable behavior; [cluster/design.md](cluster/design.md) owns multi-node leasing, routing, failover, expand-and-contract, and offline migration. This page states listener, policy, Command surface, storage, schema, Event, and secret invariants.

## Authority

Owned by space. Every context depends on a Space for its Record; `neha-host` sits strictly above `neha-space`, which never depends on `neha-host` or `neha-gateway`.

## Laws

1. The Space is the only writer of the Record, keeps it in one database, and never mutates a committed Event.
2. A reader skips an unknown Event only when its kind affects presentation alone; an unknown Authority Event requires an upgrade.
3. A listener beyond the Space's own machine requires TLS or a trusted TLS proxy, and refuses to start without either.
4. The Space validates `Host` and `Origin` before authenticating any request; bearer-token requests skip only the `Origin` check.
5. The GUI and CLI use the Command surface, with File bytes over HTTP. A Bot's built-in loop runs in-process inside the Space, and shell helpers call the Space over HTTP with a Run token.
6. A caller and Space agree on a protocol version before the first command, and every command executes at most once regardless of retries.
7. A command, its Events, and any queued Run or secret mutation commit atomically or not at all; a Run-queueing command settles when queued.
8. Every Space uses its own master key; no process-wide master key exists.

## The listener

- **Trusted proxies and Gateway auth**: Forwarded IPs come only from the last `X-Forwarded-For` of an explicit `NEHA_TRUSTED_PROXIES` peer (loopback and Workers are never implicitly trusted). Cluster accepts IPs/CIDRs only, requires `NEHA_GATEWAY_SECRET`, and verifies `X-Neha-Gateway-Signature` (≤ 30s skew) plus trusted CIDR for forwarded IPs and `/internal/*` with no loopback exception.
- **Internal routes and idle timeout**: Only Cluster serves `/internal/*`; Local and Standalone answer `404` so sandboxed Bots cannot hit control routes. Cluster TLS edges and Gateways MUST set WebSocket idle timeout ≥ 300 seconds.

### Dual origin

A Local `SingleOrigin` Space MAY serve one canonical HTTPS external origin (`--domain` or `NEHA_PUBLIC_URL`, distinct from loopback) behind a User TLS proxy; `Subdomain` MUST NOT set one.

| Request `Host` | Resolved origin | Response |
| --- | --- | --- |
| Loopback origin | `LocalLoopback` | `neha_host` cookie, no HSTS |
| External origin | `ExternalHttps` | `__Host-neha_host` (`HttpOnly`, `Secure`, `SameSite=Strict`), HSTS |
| `127.0.0.1`, `localhost`, `[::1]` | `LocalAlias` | `307` redirect to loopback preserving path/query; no cookie |
| Other or missing | None | Refused before authentication |

- **Cookie and ticket isolation**: Browser `Origin` MUST match resolved origin, CSP `connect-src` restricts to that origin, and cookies never cross origins. Passkey RP ID uses the resolved host; local tickets answer direct unforwarded loopback on local authority only.

## The deployment policy

Startup validates an immutable `DeploymentPlan` once; `SpacePlacement` prevents invalid `(DeploymentMode, Role)` states (`InProcess` for Local/Standalone, `Cluster` isolating stateless `Role::Host` with no lease node or Space runtime). Containers (`NEHA_CONTAINERIZED=1`), multi-Space, and Cluster refuse `stdio` MCP unconditionally, and tenant proxy delegation keeps Deployment Providers and internal pools direct.

## The Command surface

One Rust definition generates wire types; Control Plane owns auth, Session, invitation, and device routes. Spaces keep only `user_set_role` and `user_transfer` and serve unauthenticated bootstrap behind `Host`/`Origin` checks (`Cache-Control: no-store`, zero private data).

<<<<<<< HEAD
- **Idempotency and steering**: Retries return original results or conflicts. In-flight `steer` joins the working Run (by active pump marker) for the same Conversation, Thread, and Acting User at its next Step.
- **Attention**: Attention derives live with zero persisted state. Credential and Control requests stay Acting-User-only even in Groups; Approvals and Questions follow Chat, Group `Post`, or Space-management authority.
- **Protocol negotiation**: Callers negotiate within the Space's protocol window before decoding and ignore unknown additive fields. Closed enum additions MUST gate behind a new, previously unadvertised capability; removals keep one-release compatibility, missing security capabilities close the socket, and full access/`--cwd` require consent.
- **Streams and pairing**: `Subscribe { tail: true }` subscribes live before `last_seq`; catch-up caps at 2,000 Events (`CursorExpired` or empty tail snapshot beyond). Pairing polls a bounded queue and publishes only after token commit.
||||||| parent of 191ef5b5f (docs(specs): name protocol 31 in the Space design)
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

- **Protocol window**: callers MUST speak `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION` (closed at `31..=31`); refusals name the window before command decoding. `ServerFrame::Hello.version` echoes the caller's version, and readers MUST ignore unknown additive fields.
- **Enum and removal compatibility**: new variants of closed server-sent enums (`ServerFrame`, `ErrorCode`, `EventKind`, `DispatchTarget`, `HostFrame`, `ApprovalMode`, `ApprovalReason`, `RunStatus`, `UsageCallKind`) MUST be gated by a caller capability. Field removals or meaning changes keep the old form for one release before raising `MIN_PROTOCOL_VERSION`.
- **Version 31**: standalone Board commands, events, and closed view variants a version 30 reader cannot decode; the window therefore admits only this build's version, and a later release widens it once the previous reader reads the current payloads.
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
=======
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

- **Protocol window**: callers MUST speak `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION` (closed at `31..=31`); refusals name the window before command decoding. `ServerFrame::Hello.version` echoes the caller's version, and readers MUST ignore unknown additive fields.
- **Enum and removal compatibility**: new variants of closed server-sent enums (`ServerFrame`, `ErrorCode`, `EventKind`, `DispatchTarget`, `HostFrame`, `ApprovalMode`, `ApprovalReason`, `RunStatus`, `UsageCallKind`) MUST be gated by a caller capability. Field removals or meaning changes keep the old form for one release before raising `MIN_PROTOCOL_VERSION`.
- **Version 31**: adds standalone Board commands, events, and closed view variants a version 30 reader cannot decode. The window therefore admits only this build's version; a later release widens it once the previous reader reads the current payloads.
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
>>>>>>> 191ef5b5f (docs(specs): name protocol 31 in the Space design)

## Storage

On-disk Deployments separate `$NEHA_HOME/host/` and `$NEHA_HOME/spaces/<space_id>/` (refusing flat homes). One seam backs SQLite (Local/Standalone default) and PostgreSQL (optional Standalone, mandatory Cluster, `space_id`-scoped rows with per-Space pool limits).

- **Cluster locks**: Cluster refuses SQLite, local File stores, or missing KEK. SQLite locks `<home>/space.lock`, PostgreSQL uses [single-writer leases](cluster/design.md#single-writer-ownership-and-fencing), and singletons MUST use DB leases or `pg_try_advisory_xact_lock`, never session advisory locks.
- **File durability**: Content-hashed Files live under disjoint `<base>/spaces/<space_id>/`, committing bytes before Events in append-only stores. Startup refuses bad credentials while tolerating unreachable stores; purge deletes objects only after Record deletion.
- **Stateless Pods and projections**: Durable auxiliary state lives in PostgreSQL or the File store (only scratch and catalog caches stay ephemeral). Snapshots and projections are rebuildable read models certified by a trust manifest (stale manifests replay from seq 0); PostgreSQL prefixes PKs/indexes with `space_id` and omits FTS tables.

## Schema version

Databases store `schema_version` (`user_version` in SQLite) and `min_reader_version` (unchanged by Presentation Events; no automatic backup). SQLite migrates atomically and refuses `schema_version > build` before `min_reader_version > build`; PostgreSQL starts fresh at baseline without SQLite migrations or retired tables, and Cluster follows [expand and contract](cluster/design.md#postgresql-expand-and-contract).

## Events

Every Event carries a Kernel-owned kind, version, author, and validated payload (Plugins declare none); Presentation Events reach capable callers while advancing skipped cursors in Record order.

- **Replay boundaries**: Role/transfer Events are Space-Owner Authority Events, and Group Grants are sole Group authority. Steers and memory answers replay deterministically, compaction keeps original Messages, and Vault/invitation Events carry zero secrets or digests.
- **Visibility**: Events default to author or Acting User (hidden Events advance cursors), while Space metadata reaches all Accounts, Personal Providers stay owner-only, and invitation notices stay Owner/Admin-only. Group Events follow `Read` Grants (public vs private deletion), and Run outputs/screenshots stay Acting-User-only.

## Chat state

The Space projects one state per Chat strictly from Run and Approval Events, converging identically on restart and live follow. `active_run` is the earliest waiting Run, else earliest working Run, else null.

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

## Secrets

- **Master key and KEK**: Secrets use AES-256-GCM under the Space's master key (`NEHA_MASTER_KEY` never read; Local uses `0600` `secrets/master.key`). KEK sealing (optional Standalone, mandatory Cluster via `NEHA_KEK`/`NEHA_KEK_FILE`) seals into `space_master_keys` (AAD `b"neha/master-key/v1\0" + space_scope`); existing rows win and concurrent opens converge.
- **Domain AADs and atomicity**: `vault_values` binds `(entry, owner, sealed)` generation without falling back on corrupt/missing rows; `space_secrets` binds `(space_scope, name)` with persistent `meta` identity. Vault values, Event-tied secrets, and quota/default-model mutations commit atomically with Events; idempotent replays skip secret writes.

## Gaps

- Protocol version negotiation admits only the closed window `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION`; forward negotiation is not implemented.
- `host_config` is not implemented; Hosting reads its pairwise subject key from `host/host.key` or `NEHA_HOST_KEY`.
