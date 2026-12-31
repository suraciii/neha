# Architecture

This page states the shape of Neha: what runs where, how the parts talk, and where each boundary is enforced. [specs/](../specs/) states behavior and boundaries; [Ownership](#ownership) states which one wins.

## Forms and processes

Neha is one Rust codebase running as a Control Plane (identity, credentials, Space directory, Account Credits and compute policy) and one or more Space runtimes (each the sole writer of its Record). The Control Plane lives in `neha-host`; `neha-deployment` owns the live Deployment runtime that composes it with Space runtimes.

| Form | Processes | How it reaches the Deployment |
| --- | --- | --- |
| Server, `neha serve` | Control Plane and one or more Space runtimes | Loopback, or an HTTPS origin behind a TLS proxy |
| Desktop app | Electron shell, `neha serve` (Local), and `neha computer` | Loads Local or Hosted Space; closing hides to tray unless configured to quit |
| Web / Android | None / Capacitor shell | Browser or system WebView (no JS bridge on Space pages) |
| CLI, `neha <command>` | Client | Control Plane HTTP for accounts; Space command surface for work |
| Local Computer | `neha computer` | Outbound Computer channel initiated from the machine |
| Worker | One `neha-worker` per Hosted Computer (Docker or Kubernetes) | Outbound Computer channel initiated from the container or Pod |
| Gateway | `neha-gateway` (Cluster stateless HTTP/WS proxy) | Routes Control Plane traffic to host handlers and Space traffic to owner Pods |
| Relay | `neha-relay` (stateless WebSocket/Yamux tunnel server) and the tunnel client in `neha serve --relay` ([Run a Neha Relay](../docs/relay.md)) | The computer running the Local Space opens an outbound tunnel; public HTTPS on `https://<slug>.<relay-domain>` forwards to the Space through it |
| Supervisor | `neha-supervisor-docker` or `neha-supervisor-k8s` | Internal HTTP + monotonic epoch from Space; never public |

Three topologies compose with two address modes (`SingleOrigin` for single-Space Deployments; `Subdomain` for multi-Space Deployments):

| Topology | Control Plane DB | Space DB and File store | Keys | Single-writer ownership | Worker runtime |
| --- | --- | --- | --- | --- | --- |
| Local | SQLite (`$NEHA_HOME/host/`) | SQLite per Space; local dir or S3 | One master key per Space | Space file lock | `bubblewrap` or local Docker Supervisor |
| Standalone | PostgreSQL | PostgreSQL; local dir or S3 | One master key per Space (optional KEK) | PostgreSQL leases with fencing | `bubblewrap` or Docker Supervisor ([Container deployment](container-deployment.md)) |
| Cluster | PostgreSQL | PostgreSQL and S3 | One master key per Space (KEK-sealed) | PostgreSQL leases with fencing | Kubernetes Supervisor (`kube-rs`) |

```text
                 CLI, Web, desktop window, Android
                                │
                 ┌──────────────┴───────────────┐
                 │ Edge router                  │
                 │ SingleOrigin or Subdomain    │
                 └──────┬───────────────┬───────┘
                        │               │
            Account and directory     Space work
                        │               │
                 ┌──────▼───────┐  ┌────▼──────────────────┐
                 │ Control Plane│◄─┤ One or more Spaces    │
                 │ Accounts,    │  │ Record, Bots, Files,  │──► Model providers
                 │ Host Session │  │ Vault, approval gate, │──► MCP servers
                 │ credentials, │  │ MCP client            │
                 │ invitations, │  └───┬──────────────┬────┘
                 │ directory    │      │ File bytes   │ Computer channels
                 └──────────────┘      ▼              ▲
                        authority   File store   Local Computer or Worker
```

In Cluster topology, `neha-gateway` routes behind a TLS Ingress to `neha-space` (`--role all`, or split `neha-host` with `--role host`) and `neha-supervisor-k8s` manages isolated Worker Pods (`neha-workers` namespace) over internal HTTP with durable epoch fencing. See [Cluster](../specs/space/cluster.md) and [Hosted Worker](../specs/computer/worker.md).

The built-in Bot loop runs in-process inside the Space; only the Bot's Computer-side shell CLI carries the run token over HTTP. See [Bot](../specs/bot/README.md).

## Four planes

Clients, Computers, Model providers, and MCP servers use four isolated planes that never share a connection:

- **Command surface**: Typed WebSocket commands and Record event stream between a Space and GUI/CLI; Files travel over HTTP. Declare public HTTP and WebSocket paths in the `endpoints` module of `neha-host-api` or `neha-space-api`. Routers use the pattern constants. Clients pass raw path segments to the builders and supply the origin, query, and transport separately; `just check-arch` rejects hard-coded `/api/` paths in UI template/URL literals and the `neha-app` request builders. `neha-wire` generates the TypeScript paths and wire types under `ui/src/generated` plus the Desktop and Android endpoint modules; `just wire-types` checks all three. See [Space](../specs/space/README.md).
- **Computer channel**: Local Computers and Workers dial out over HTTPS/WSS (screens use dedicated outbound WebSockets); SSH Computers are dialed by the Space. See [Computer](../specs/computer/README.md).
- **Model access**: Model calls leave from the Space via provider-neutral adapters (OpenAI Chat Completions, OpenAI Responses, Anthropic Messages). Hosted Deployments resolve Deployment Models, credit balances, and Hosted Compute policy through the domain-owned billing ports (re-exported by `neha_space::seam`), the Host Control Plane seam (`neha_host::control_plane::seam`), and the shared transfer vocabulary in `neha::seam`. See [Model and Billing](../specs/model-billing.md).
- **Tool access**: MCP calls leave from the Space with Vault credentials that never reach a Computer or Bot. See [Plugin](../specs/plugin.md).

## Record, storage, and extensions

- **Storage split**: Each Space owns one Record database (authoritative relational entity and fact tables, an ordered prunable `events` stream, independent `commands` idempotency receipts, plus billing and channel tables); File bytes and Plugin archives live in the File store (local dir or S3). Control Plane state (Accounts, Host Sessions, Deployment Provider keys sealed under `host.key`, Account Credits, and stateless Cluster auth ceremonies) stays strictly outside every Space database and backup. See [Space](../specs/space/README.md) and [Messaging](../specs/messaging/README.md).
- **In-memory mirror boundary**: A Space's single-writer owner hydrates and mirrors only bounded configuration and access-control entities, active Runs, and pending or active-Run Questions in Hot `State`, updated synchronously on commit. Row derivation follows one boundary rule: when an entity has events, the reducer is the only after-image derivation, canonical rows are a function of those after-images, and the projection writer commits them together with bounded `events` and independent `commands` receipts in the same transaction; a command never derives a second row copy for an entity that has events. Writes with no event travel directly on the `AppendRequest` (`SecretWrite`, `VaultValueWrite`, `QuotaPolicyWrite`, `ReasoningWrite`, `RunMetadataWrite`, `ContinuationWrite`) in that same transaction; a Member monthly quota write uses its own `set_member_quota_with_command` transaction that commits the quota and its command receipt together. Unbounded operational histories (messages, Files and File scopes, Group Threads, Pages and versions, Page ACLs, Tasks, Approvals, Memories, Vault requests and uses, Compactions, Automation firings, terminal Runs, and historical Questions) are written directly to their canonical SQL tables in the commit batch and read through batch-scoped cold snapshots named up front by the cold read planner. A reducer moves an entity out of Hot state at its event point (a `Change::Evict` removes the Hot key without a SQL delete); there is no post-commit history eviction pass.
- **Projected store boundary**: `neha-record`'s `ProjectedStore` is the sole production event writer and owner of the live projection. It implements no `Deref`, so callers use explicit access paths: `reader()` for reads, `processes()`, `channels()`, `usage()`, and `archives()` for sub-ports, and `backend()`/`record()` as escape hatches to the record backend. The low-level `Store` in `neha-record-sql` keeps its `Deref<Target = dyn RecordBackend>` because it holds no projection invariant.
- **Projection trust and recovery**: Space schema floors are PostgreSQL online `SCHEMA_VERSION - 2` (the rolling N-2 window, defined in [schema.rs](../crates/neha/src/schema.rs)), PostgreSQL offline migration 63, and SQLite 69. Canonical relational tables are the authoritative truth on both backends. Runtime open has only three outcomes: `Fresh` (empty Space), `Trusted` (hydrate Hot `State` directly from the canonical tables at `last_seq`), and `Refuse` (the saved state cannot be trusted; the operator restores the backup taken before upgrading, which the Desktop app also keeps automatically for local Spaces). Runtime replay, `CatchUp`, and `seq=0` rebuild are gone; an offline `rebuild_projections_in_tx` helper remains for migration fixtures and benchmarks, and offline `migrate-db` requires a trusted source. Writers keep writing the legacy `projection_seq` / `hot_state_manifest_version` / `max_authority_kind_version` markers only while the Space's `min_reader_version` is below `78` (`MARKER_RETIREMENT_SCHEMA_VERSION`), so schema-77 readers retain them during a rolling upgrade; normal reads and hydration use `last_seq`. Open reads only `projection_seq` for cursor equality below that same gate, after which the check stops. A missing or malformed gate keeps legacy writes enabled. The next release removes the marker code and keys. There is no `markers_retired` key. See [Upgrade a Space](../docs/upgrading.md).
- **PostgreSQL build boundary**: SQL dialects and parameter values compile in every build. Gate PostgreSQL connections, queries and their test modules at the backend boundary. The default `neha-app` dependency tree must not include `sqlx-postgres`; a PostgreSQL URL must never silently open a local database.
- **Multi-tenant SQL isolation**: On PostgreSQL, every Space table leads its primary key and unique indexes with `space_id` and avoids cross-table physical foreign keys and cross-Space joins so RLS, single-Space locality, hash partitioning, and future multi-database sharding stay clean. Single-Space SQLite business tables (everything except `space_master_keys`) stay `space_id`-free behind `neha-sql`.
- **Zero local volumes in Cluster**: Durable auxiliary state lives in the database; Hosted Computer Workspaces live under Space home locally or on per-Worker PVCs in Cluster.
- **Plugin kernel**: The [Kernel](../CONTEXT.md) uses closed static dispatch with zero dynamic runtime registries. Installed Plugins add MCP servers and Skills as data without executing code on install. See [Plugin](../specs/plugin.md).
- **Authority gates**: Computer grants, Approval/Question/Vault ownership, Model-scope rules, Member monthly limits, Account Credit admission, and SSH guards are enforced in the Space before execution or upstream calls. See [Bot](../specs/bot/README.md), [Approvals](../specs/bot/approvals.md), [Model and Billing](../specs/model-billing.md), and [Computer](../specs/computer/README.md).

## Repository layout and layering

```text
crates/
  neha/                    domain: Record and command-surface types, config, identity, seam, provider-neutral Model vocabulary, schema versions, SpaceBackend contracts; zero sibling deps, no I/O
  neha-loop/               domain: built-in Bot loop and tool-loop protocol types
  neha-record/             domain: Record state, projections, commit rules, Conversation drafts/routing, billing and approval-text rules
  neha-vault/              domain: Vault selection, secret scrubbing, and SSH metadata validation rules
  neha-bot/                domain: Bot runtime engine, ports, automation/expiry rules, process sessions/events, and the Run queue/loop
  neha-space-api/          app (api): Space projections and command response wire contracts; no I/O
  neha-host-api/           app (api): Control Plane HTTP wire contracts; no I/O
  neha-sql/                infra (base): SQLx connection-pool, transaction, and RLS primitives
  neha-crypto/             infra (base): AEAD and key-derivation primitives
  neha-net/                infra (base): HTTP/egress policy, proxy, authority, TLS transport primitives, and operating-system clock readings
  neha-telemetry/          infra (base): metrics and diagnostics
  neha-push-relay/         infra: Push Relay protocol, shared HTTP/SSE handlers, runtime, and pure in-memory mailbox
  neha-sandbox/            infra (base): local sandbox runtime and process isolation
  neha-blob/               infra: File blob store (OpenDAL)
  neha-channel/            infra: external Chat channel protocol clients
  neha-computer/           infra (base): in-process Computer runtime, channel vocabulary, and picture encoding
  neha-computer-daemon/    infra: resident Computer daemon, desktop/screen drivers, browser tools, and `neha-worker`
  neha-mcp/                infra: MCP clients, plugins, package indexes, skills, secret scrubbing
  neha-model-client/       infra: Model provider clients, catalogs, and SSE streaming
  neha-p2p/                infra: self-hosted peer-to-peer transport and rendezvous adapter (`iroh`)
  neha-record-sql/         infra: SQLite/PostgreSQL Record store, schema, migrations, and the Space identity and offline-channel SQL
  neha-ssh/                infra: SSH client and credential wrapper
  neha-supervisor-client/  infra: Supervisor HTTP client and Worker lifecycle contracts
  neha-space/              app: Space runtime, HTTP/WS surface, Bot delivery adapters, and the 3-tier Space app
  neha-host/               app: pure Control Plane: Accounts, Sessions, keys, directory, credits, OAuth/OIDC, the HostStore contract, and the authoritative Host schema definitions (SQLite and PostgreSQL)
  neha-deployment/         app: Deployment runtime: live Space lifecycle, channel host, offline migration, and unified Space+Host PostgreSQL initialization/rollout
  neha-gateway/            app: stateless Cluster HTTP/WS router
  neha-p2p-ffi/            app: UniFFI bindings for the self-hosted P2P transport (Android shell)
  neha-relay/              app: standalone WebSocket/Yamux tunnel server and the tunnel client for `neha serve --relay`
  neha-supervisor-docker/  app: Docker Worker Supervisor (Local and Standalone)
  neha-supervisor-k8s/     app: Kubernetes Worker Supervisor (`kube-rs`)
  neha-app/                app: `neha` CLI and server binary
  neha-wire/               app: TypeScript wire type generator
apps/desktop/              Electron shell (outside Cargo workspace)
apps/android/              Capacitor shell (outside Cargo workspace; Space runs in bridge-free WebView)
ui/                        Solid client shared by Web, Desktop, and Android
deploy/                    Dockerfiles, Compose, and Kubernetes manifests
docs/  eng/  scripts/  specs/
```

### Three-layer workspace architecture

Every Rust crate declares its architectural layer in `[package.metadata.arch]` (`layer = "domain" | "infra" | "app"`). Two optional flags narrow special roles: `base = true` on shared `infra` capability primitives and `api = true` on zero-I/O `app` wire contracts (`*-api`).

```text
app (composition root, delivery shells, wire contracts *-api, binaries)
 ├── orchestrates ──► domain (shared kernel, pure state/ports, peer domain engines)
 └── wires ─────────► infra  (heavy I/O & protocol adapters; implement domain ports)
```

The workspace has 33 crates: 5 domain, 6 `infra(base)` capability crates, 10 `infra` adapters, and 12 `app` crates. The domain layer contains `neha`, `neha-loop`, `neha-record`, `neha-vault`, and `neha-bot`. The infra base capability crates are `neha-sql`, `neha-crypto`, `neha-net`, `neha-telemetry`, `neha-sandbox`, and `neha-computer`; the infra adapters are `neha-blob`, `neha-channel`, `neha-computer-daemon`, `neha-mcp`, `neha-model-client`, `neha-p2p`, `neha-push-relay`, `neha-record-sql`, `neha-ssh`, and `neha-supervisor-client`. The app layer contains `neha-space`, `neha-host`, `neha-deployment`, `neha-p2p-ffi`, `neha-relay`, `neha-gateway`, `neha-supervisor-docker`, `neha-supervisor-k8s`, `neha-app`, `neha-wire`, and the two `*-api` wire crates.

Four rules govern layer boundaries and crate dependencies:

1. **`domain` stays free of heavy I/O and upper layers**: `domain` crates (such as `neha` and `neha-loop`) must not depend directly or transitively on `infra`, `app`, `*-api`, or heavy I/O crates (such as `sqlx`, `opendal`, `russh`, `axum`, `reqwest`, `opentelemetry`, or `kube`; [`scripts/check_arch.py`](../scripts/check_arch.py) holds the authoritative list). Peer domains within `domain` follow the one-way relationships in [CONTEXT.md](../CONTEXT.md#relationships).
2. **`infra` inverts toward `domain` and stays parallel**: `infra` adapters implement coarse-grained `domain` port traits and must not depend on `app` or sibling `infra` adapters. Shared technical primitives live in concrete capability crates marked `base = true` (such as `neha-net`, `neha-telemetry`, or `neha-crypto`), which `infra` adapters and `app` shells may share while `domain` stays decoupled.
3. **`app` is the sole composition root**: `app` wires concrete `infra` implementations into `domain` ports (preferring coarse-grained `Arc<dyn Port>` over generic contagion) and owns transport delivery and process lifecycles. Wire contract crates (`layer = "app"`, `api = true`) depend only on `domain` so `neha-wire` and clients compile without server or I/O dependencies.
4. **Space is a boundary, not a domain parent**: Space / Record is a supporting trust and Record boundary ([Space](../specs/space/README.md)); Bot, Computer, Messaging, Board, Vault, Plugin, and Billing are peer domains. New parallel domain crates must not carry a `neha-space-` prefix.

### Enforced boundaries

- **Rust 3-layer workspace matrix, transitive purity, and `neha-space` 3-tier layering (`just check-arch`, `just check-arch-metadata`)**: [`scripts/check_arch.py`](../scripts/check_arch.py) is the authoritative definition of the workspace layer matrix, `[package.metadata.arch]` rules, forbidden crate dependencies, transitive layer and heavy-I/O purity, `neha-space` tier aliases and module fences, and every shrinking allowlist. It validates metadata on every workspace member, checks purity through `cargo metadata --all-features` (normal and build edges count; dev-only edges do not), bans catch-all crate suffixes and new `neha-space-*` prefixes, and enforces the Tier 3 spine DAG (`space -> server -> commands -> {board, vault}`). It also limits production `FROM events` / `JOIN events` / `events_from` access to the event-stream, fanout, pruning, migration, and compatibility-fallback modules in `EVENT_READ_ALLOWLIST`; a new fact belongs in its canonical table.
- **Command domains**: `COMMAND_DOMAIN_MODULES` assigns handlers to the seventeen domains routed by `commands/dispatch`, and `COMMAND_SHARED_MODULES` lists every other top-level module under `commands/`; an unclassified or stale entry fails the gate. A domain calls another only for explicit orchestration listed in `COMMAND_CROSS_DOMAIN_ALLOWLIST`; new or stale edges fail the gate. Shared policy, discovery, Webhook admission, and post-commit cleanup live outside the handlers that use them. At dispatch, lend handlers `Core` or a domain environment assembled in `commands/context/env.rs`. `just check-arch` rejects the full `CommandContext` and `CommandContextBuilder` facades and the `CommandPlane::dispatch_context` / `dispatch_context_builder` constructors in production domain modules and `dispatch/<domain>.rs` routers (`dispatch/mod.rs` is the sole facade); the unique constructor names keep that check receiver-independent without touching `anyhow::Context::context`. Pass a smaller dependency to a shared helper when it needs only the projection or a credential store. Nested management writes borrow the caller's existing guards through `LentLocks` instead of reacquiring them. Build new command receipts from the declared response types before recording them; replay the stored JSON unchanged so older receipts remain valid.
- **Domain purity and injected time (`just check-arch`)**: production code of every `domain` crate never names `std::fs`, `std::env`, `std::process`, `tokio::{fs,net,process,time}`, `SystemTime::now`, `Instant::now`, or `Timestamp::now`; `DOMAIN_IO_ALLOWLIST` is empty, so any new access fails the gate (and `ENGINE_TOKIO_ALLOWED_FEATURES` excludes `tokio/time`). Time enters through the shared `neha::clock::Clock` domain seam, which carries UTC wall time and a monotonic instant (`ManualClock` advances both atomically for tests), or a narrow injected callback. `neha_net::clock::SystemClock` is the canonical production `Clock` (re-exported for compatibility); `neha-net` owns the shared operating-system wall-clock readings.
- **Normal SQLx boundary (`just check-arch`)**: only `neha-sql`, `neha-record-sql`, `neha-host`, `neha-deployment`, and `neha-gateway` may declare a normal/build `sqlx` dependency, forward a Cargo feature to `sqlx`, or name `sqlx` in production Rust source. `[dev-dependencies]`, `#[cfg(test)]`, `#[cfg(feature = "test-support")]`, and test-only files are exempt. `neha-space` and `neha-app` route through `neha_record_sql` instead: its `db` module forwards the dialect/transaction facade, and `neha-space` may not depend directly on `neha-sql`, so every Space table's SQL lives in `neha-record-sql`. The SQLite/PG schema helpers live in `neha-sql`, so `neha-host` never depends on `neha-record-sql`.
- **Single-wrapper external dependency bans (`just deny`)**: [`deny.toml`](../deny.toml) restricts heavy external libraries (such as `argon2`, `kube`, `k8s-openapi`, `prometheus`, `uniffi`, `webauthn-rs`, `jsonwebtoken`, `lettre`, `opendal`, `russh`, `russh-sftp`, `opentelemetry-prometheus`, `sad-web-push`, `eventsource-stream2`, and `yamux`) to designated wrapper crates via `[bans]` `wrappers`.
- **Control Plane and Deployment layering (`neha-host`, `neha-deployment`)**: `neha-host` is the pure Control Plane; `control_plane` owns Accounts, Sessions, directory, Providers, and credits without touching Space runtimes, and `neha_host::store::schema` owns the authoritative Host schema definitions and pure Host schema helpers for both backends. Production callers reach Host state only through the Control Plane facades (`spaces`, `sessions`, `accounts`, `maintenance`) or the cross-plane PostgreSQL `control_pool`; the raw `ControlPlane::store()` is test-only, and `just check-arch` enforces both rules. The exact forbidden cross-plane dependencies live in [`scripts/check_arch.py`](../scripts/check_arch.py). `neha-deployment` is the app-layer Deployment runtime: it owns the live Space lifecycle, channel host, offline migration, and unified Space+Host PostgreSQL initialization/rollout (including cross-schema index repair), and implements `HostState` for its runtime. `neha-space` and `neha-host` cannot depend on each other, neither may depend on `neha-relay`, and `neha-space` cannot depend on `neha-deployment`.
- **Relay transport (`neha-relay`)**: `neha-relay` is the standalone Local Relay tunnel server and the laptop-side tunnel client that `neha serve --relay` runs. It must not depend on `neha-space`, `neha-host`, `neha-host-api`, `neha-gateway`, `neha-deployment`, `neha-space-api`, `neha-sql`, `neha-record-sql`, or `sqlx`; `neha-space` and `neha-host` must not depend on it. Its optional `[push]` mode reuses the SQL-free `neha-push-relay` crate (protocol, shared HTTP/SSE handlers, runtime, and in-memory mailbox); the Host plane injects its SQLite/PostgreSQL store and Host/Space Session auth into the same handlers. `neha-app` wires the client into `neha serve --relay`.
- **Browser client FSD (`just ui-check`)**: `ui/src` enforces `app -> pages -> widgets -> entities -> shared` with Steiger (`ui/steiger.config.js`). See [ui/README.md](../ui/README.md).

## Adding a crate and toolchain

- Add a crate only when a capability needs an independent dependency set, failure domain, build target, or compile-time domain boundary (never for line count). Declare `[package.metadata.arch]`, inherit `[workspace.package]` and `[lints] workspace = true`, and share repeated deps in root `[workspace.dependencies]`.
- Name shared `infra` crates after a concrete capability (such as `neha-net`, `neha-telemetry`, or `neha-crypto`) with `base = true`, never a catch-all bucket (banned suffixes live in [`scripts/check_arch.py`](../scripts/check_arch.py)). When extracting a heavy external library into its own `infra` wrapper crate, update the matching `wrappers` entry in [`deny.toml`](../deny.toml) in the same change.
- Rust toolchain is pinned in [`rust-toolchain.toml`](../rust-toolchain.toml) (see [docs/building.md](../docs/building.md)); dependencies must be GPL-3.0-only compatible (`cargo deny check`). Configs owned by Neha use TOML.
- Long-lived connections carry application heartbeats; diagnostics emit JSON to stderr ([diagnostics](diagnostics.md)); Standalone upgrades support N-1 in-place migrations while Cluster uses expand-and-contract rolling upgrades.

## Ownership

One module owns each rule. An adapter may translate between models, but a second copy of a rule is a defect.

Documentation ownership follows the same boundary:

- [CONTEXT.md](../CONTEXT.md) owns the domain model, subdomain classification, context relationships, and ubiquitous language (no crate or implementation details).
- [specs/](../specs/AGENTS.md#topic-index) owns human-ratified, slow-variable product boundaries, trade-offs, and principles (no crate layering or code structure).
- `eng/architecture.md` owns engineering shape, the 3-layer workspace model, and crate dependency norms; [CODING_STANDARDS.md](../CODING_STANDARDS.md) owns reviewer judgment rules.
- [`scripts/check_arch.py`](../scripts/check_arch.py) and [`deny.toml`](../deny.toml) enforce repeatable workspace and layering rules deterministically in CI.

When engineering docs and specifications disagree, the specification is authoritative and this page must be corrected in the same change.
