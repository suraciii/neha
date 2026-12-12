# Architecture

This page states the shape of Neha: what runs where, how the parts talk, and where each rule is enforced. [specs/](../specs/) states behavior and boundaries; [Ownership](#ownership) states which one wins.

## Forms and processes

Neha is one Rust codebase that runs in several forms. A Deployment has one Control Plane and one or more Space runtimes. The Control Plane owns identity and the Space directory; each Space is the only writer of its Record.

| Form | Processes | How it reaches the Deployment |
| --- | --- | --- |
| Server, `neha serve` | One Control Plane and one or more Space runtimes | Listens on loopback, or on an origin its Operator binds behind a TLS proxy |
| Desktop app | An Electron shell, a `neha serve` child for a Local Deployment, an optional local `neha supervisor` child when isolated Hosted Computers are enabled, and a `neha computer` child for a Local Computer | The window loads the Local Space or a Hosted Space; closing the window hides the app, and the Deployment keeps running unless the User set the app to exit |
| Web | None | Any browser; the Control Plane or Space serves the client |
| Android app | A Capacitor shell | Connects to a Space; the same UI runs in the system WebView |
| CLI, `neha <command>` | A client | Account operations reach the Control Plane; Space work uses the command surface |
| Local Computer | `neha computer`, a resident process on a machine a User controls | An outbound connection it initiates |
| Worker | One process per Hosted Computer in a Docker container (Local Space with the local Supervisor, or Standalone) or Kubernetes Pod (Cluster) | An outbound Computer channel it initiates |
| Hosted Deployment | A Control Plane and its Space runtimes on a server (Standalone) or Kubernetes cluster (Cluster) | Direct proxy (Standalone) or Deployment-aware Gateway (Cluster) |
| Gateway | A stateless HTTP and WebSocket routing proxy in a Cluster deployment (`neha-gateway`) | Routes Control Plane traffic to stateless host handlers and Space traffic to each Space's owner Pod |
| Supervisor | An internal control process for Docker (the `neha-supervisor-docker` binary in the Standalone container; `neha supervisor` in the desktop app) or Kubernetes via `kube-rs` (Cluster) | Internal HTTP from a Space; never public |

A Deployment runs in one of three topologies: **Local** (personal computer), **Standalone** (single host, native or Docker Compose), or **Cluster** (multi-node Kubernetes high availability). Every topology has one Control Plane and one or more Spaces.

Two address modes compose with those topologies. `SingleOrigin` serves the Control Plane's `/api/host/*` and the default Space from one origin; it covers Local and Hosted single-Space Deployments. `Subdomain` serves the Control Plane at the root domain and each Space at `<address>.<domain>`; it covers Hosted multi-Space Deployments.

SingleOrigin uses one Host Session cookie for the Control Plane and the default Space. Subdomain keeps a root Host Session cookie and gives each Space its own credential through `/__auth`. Local is the only Deployment that uses usernames; every Hosted Deployment uses email and otherwise shares business and security rules.

| Topology | Control Plane database | Space database and store | Keys | Single-writer ownership | Worker runtime |
| --- | --- | --- | --- | --- | --- |
| Local | SQLite under `$NEHA_HOME/host/` | One SQLite database under each `$NEHA_HOME/spaces/<space_id>/`; local directory or S3 for bytes | One master key per Space | Space file lock; one process serves the Control Plane | Process-local (`bubblewrap`) or optional local Docker Supervisor (`neha-supervisor-docker`) |
| Standalone | SQLite under the Deployment root, or PostgreSQL | One database per Space; local directory or S3 for bytes | One master key per Space, optionally KEK-sealed | Each Space's file lock or PostgreSQL lease | Process-local (`bubblewrap`) or Docker Supervisor (`neha-supervisor-docker`, [Container deployment](container-deployment.md)) |
| Cluster | PostgreSQL (mandatory) | PostgreSQL and S3 (mandatory) | One master key per Space, KEK-sealed | PostgreSQL Space leases with fencing | Kubernetes Supervisor (`kube-rs`) |

[Space](../specs/space/product.md) states deployment behavior, [Space design](../specs/space/design.md) states storage, leasing, and Cluster routing contracts, and [Computer design](../specs/computer/design.md) states Worker lifecycle and isolation contracts.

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

In the Cluster topology, one `neha` binary runs behind a TLS Ingress with role selection specified in [Space design](../specs/space/design.md#cluster-routing). Small and medium clusters run `neha-gateway`, `neha-space`, and `neha-supervisor-k8s`, where `neha-space` runs with `--role all` and also serves stateless Control Plane requests. Large clusters may split that handling into a separate `neha-host` Deployment running `--role host`.

```text
Internet (HTTPS / WSS, one origin or <domain> and *.<domain>)
   │
Ingress (TLS termination)
   │
┌──▼─────────────── Namespace: neha-system ──────────────────────────┐
│  neha-gateway (N stateless replicas; streams HTTP and WebSockets)  │
│    ├── SingleOrigin /api/host/* ─► neha-host (or Space --role all) │
│    ├── SingleOrigin other paths ──► default Space's owner Pod      │
│    ├── Subdomain root ───────────► neha-host (or Space --role all) │
│    └── <address>.<domain> ───────► owner neha-space Pod            │
│                                     │ internal HTTP + epoch        │
│                                     ▼                              │
│                              neha-supervisor-k8s (kube-rs, RBAC)   │
└──┬──────────────────────────────────┼──────────────────────────────┘
   │                                  │ Kubernetes API
   ▼                                  ▼
HA PostgreSQL + S3 + KMS      Namespace: neha-workers
                              Worker Pods (Kata/gVisor + Per-Worker PVC
                              + NetworkPolicy) ──► outbound WS to gateway
```

The built-in Bot loop runs inside the Space process and calls the Space's domain code in-process through the run `Recorder`/`Runtime`; it does not open a command-surface connection. Only the Bot's Computer-side shell CLI (`neha file get`, `neha chat send --file`, `neha page save`) carries the run token over the `/api/bot/*` HTTP surface. A Worker reaches a Computer over the same computer channel as a Local Computer. [Bot](../specs/bot/design.md#where-work-runs) states where work runs.

A single-Space Deployment uses a one-step setup that creates its first Account and default Space together. A multi-Space Deployment uses an Operator token to create its first Operator Account. [Identity](../specs/identity/product.md) states both flows.

## Four planes

Neha's clients, its Computers, Model providers, and MCP servers use four planes that never share a connection. Account operations use the Control Plane's HTTP surface; Space operations use the Space's command surface.

### Command surface

The command surface carries typed commands and events between a Space and each GUI, CLI, or Bot, over one WebSocket; files travel over HTTP. It owns Space work, including role changes and ownership transfers. [Space](../specs/space/design.md#the-command-surface) states the Laws, including versioning and capability negotiation.

The Rust types are the single source of the client's wire types. [`crates/neha-wire`](../crates/neha-wire/src/main.rs) writes them into [`ui/src/generated`](../ui/src/generated), [`ui/src/shared/api/wire/wire.ts`](../ui/src/shared/api/wire/wire.ts) re-exports them under the names the client reads, and `just wire-types` in `just ci` fails when the committed files drift. Protocol 25 removes the Space-local identity commands; older clients are refused at the handshake. A wire change starts in Rust; the generated files are not edited by hand.

### Computer channel

A Local Computer and a Worker connect out and listen on no network port; the Space dials an SSH Computer over SSH instead. Control and data share one HTTPS connection, and each screen is its own outbound WebSocket. [Computer](../specs/computer/design.md) states the Laws.

### Model access

The built-in loop's Model calls leave from the Space, never from a Computer. One thin adapter serves each protocol, OpenAI Chat Completions, OpenAI Responses, or Anthropic Messages, and a provider-neutral vocabulary sits between the adapters and the Bot loop. On a Hosted Deployment, the Space reads its Hosted Compute rate and pause from the Control Plane. On a multi-Space Deployment, it also resolves published Deployment Models, credit balances, and idempotent credit and compute debits in-process through the Control Plane's `DelegatedModels` seam, unsealing Deployment Provider API keys only in memory for the upstream call while keeping per-Space in-flight quota reservations inside the Space's single-writer runtime. [Model](../specs/model/design.md) states the Laws, and [Billing](../specs/billing/design.md#admission) states the shared balance and admission.

### Tool access

Calls to an MCP server leave from the Space too, with a credential from the Vault that never reaches a Computer or a Bot. The resolved Deployment policy decides whether `stdio` and private endpoints are allowed. [Plugin](../specs/plugin/design.md) states the Laws.

## Record and storage

Each Space keeps its Record in one database behind a storage seam: SQLite by default for Local and Standalone, or PostgreSQL (optional for Standalone, mandatory for Cluster). The Record is an append-only log plus projections, alongside auxiliary billing tables (`usage_records`, `compute_usage_records`, `space_quota_policy`, and `space_member_quotas`) that record immutable per-attempt Model usage, per-slice Hosted Compute usage, and Space Member spending limits. The Control Plane keeps every Account, Host Session, credential, invitation, Deployment Provider, Space credit balance, credit grant ledger, Deployment Model and Compute usage ledgers, Hosted Compute rate, and Hosted Compute pause in its own database, sealing Deployment Provider API keys under the Control Plane's `host.key` so Operator credentials never enter any Space database or backup.

Billing owns the Model and Hosted Compute ledgers, the Deployment credit balance, and the Space Member monthly limit. [Model](../specs/model/design.md), [Computer](../specs/computer/design.md), and [Bot](../specs/bot/design.md) depend on it, and it depends on [Space](../specs/space/design.md#storage) and the Control Plane for the ledgers it keeps. [CONTEXT](../CONTEXT.md#relationships) states the dependency.

Space schema 39 contracted the seven retired Space-local identity tables (`tokens`, `sessions`, `device_logins`, `invitations`, `invitation_notices`, `authenticators`, and `passkeys`) in SQLite and through PostgreSQL `--contract`. Space schema 40 adds the Hosted Compute usage ledger (`compute_usage_records`).

Local and SQLite Standalone Deployments keep Control Plane state under `$NEHA_HOME/host/` and each Space under `$NEHA_HOME/spaces/<space_id>/`. Each Space has one master key, no Deployment-wide key exists, and `NEHA_MASTER_KEY` is not read. A flat single-Space home is refused at start, and the desktop shell archives its old alpha data instead.

File bytes and installed Plugin archives live in the File store the Operator configures: a local directory or one prefix of an S3-compatible bucket.

Durable auxiliary state (Web Push subscriptions, sealed Provider/MCP/VAPID secrets, and Worker tokens) lives in the database so Cluster Space Pods hold zero persistent local volumes. Each Hosted Computer keeps one Workspace root inside its Space home, either under `workspaces/<computer-id>` in Local and Standalone deployments or on a dedicated Per-Worker PVC in Cluster deployments. Several Bots may share one Hosted Computer, each in its own `<bot-id>` directory.

An external Chat channel is a delivery layer beside the browser client, the CLI, and Web Push: four auxiliary tables, `channel_connections`, `channel_inbound_messages`, `channel_approval_tags`, and `channel_run_origins`, hold its connection, routed-message receipts, Approval tags, and Run-origin state outside the Record; its bot token is sealed in `space_secrets`, and its protocol client lives in [`crates/neha-channel`](../crates/neha-channel); the Record gains no Event kind or projection table, and `PROTOCOL_VERSION` and `HOT_STATE_MANIFEST_VERSION` do not change.

The channel's delivery matrix answers a Run the connection started, and in smart sync it sends a waiting card, an Automation or Standing Work result at any duration, and a non-WeChat User Run only after 120 seconds with an open window, no fresh desktop lease, and no Mute. Approval tags persist in `channel_approval_tags`, so a restart keeps each tag bound to its own request, and `全部允许` records one Allow-once decision per waiting Approval instead of a lasting rule. The QR login's `expires_in` is seconds, and both the client and the CLI wait that lifetime with a one-second floor.

Stateless Cluster Control Plane replicas keep sign-in budgets, email codes, WebAuthn challenges, Authenticator challenges, and Space handoffs in PostgreSQL. Replica failover therefore does not interrupt an account ceremony. A Space's OAuth bind nonce belongs to one Space Owner and may remain process-local, as [Identity](../specs/identity/design.md#cluster-deployments) states.

[Space](../specs/space/design.md#storage) states storage, secret sealing, leasing, and snapshot invariants. [Computer](../specs/computer/design.md#the-workspace) states Workspace boundaries and [Container deployment](container-deployment.md) states the Standalone Docker mount layout.

## Plugin kernel

The [Kernel](../CONTEXT.md) and Neha's built-in components stay fixed; internal extension points ("seams") are static, exhaustive dispatch over a closed enum or a fixed table inside Neha's own source, not traits or dynamic registries. A new built-in case is a compile-time change to the Kernel and its record replay. A Plugin is an installable Agent Plugins archive (from the built-in official index, an external index, a pinned repository, or a local directory) that adds MCP servers and Skills to Bots as data, without executing code on install and without a Kernel case of its own; an Admin or User may also connect an MCP server directly. [Plugin](../specs/plugin/design.md#extension-points) states the extension points, the Plugin archive format, and what an installed Plugin can contribute.

## Where authority is enforced

Multiple gates govern a Bot's Runs and Actions: the Computer's owner grants what the Bot can reach on that machine, and Approval stays with the work—in a Chat the Acting User answers Approvals and Questions, while in a Group or Board any User with `Post` or `Manage` may answer them. Credential requests are always answered only by the Acting User, and Space management Approvals follow Space management authority (only the Acting User or the Bot's owner may answer). Before a Run calls a Model, the Space also enforces Model-scope and spend gates: Personal Models are restricted to private Bots (`owner_only`, in no Group, and on no shared Board) owned by the Acting User, and Space or Deployment Models enforce Space Member monthly quotas and Deployment credit balances. The same authority admits a worker-backed Hosted Computer's runtime before its Worker starts and drains it when the balance ends. For an SSH Computer, the owner's read-only setting and a per-action Approval govern each action, and the Deployment's outbound address policy governs the connection. [Bot](../specs/bot/design.md) states which text is an instruction and which is data, [Billing](../specs/billing/product.md) states admission and drain, [Model](../specs/model/product.md) states Model-scope and price rules, [Computer](../specs/computer/design.md#ssh-computers) states the SSH rules, and [Space](../specs/space/design.md) states what the Space checks before it authenticates a request.

## Repository layout

```text
crates/
  neha/           domain, record, and command-surface types; no I/O
  neha-space-api/ Space projections, directory views, and command response wire contracts; no I/O
  neha-host-api/  Control Plane HTTP wire contracts (`/api/host/*`); no I/O
  neha-loop/      the built-in Bot loop
  neha-mcp/       tool access: MCP HTTP/OAuth/stdio clients, plugins, package indexes, skills, and secret scrubbing
  neha-space/     the Space runtime: Record, projections, command surface, Bot loop adapter, and HTTP/WS server
  neha-host/      the Control Plane: Accounts, Host Sessions, passkeys, Authenticators, Space directory, credits, and database migration
  neha-gateway/   stateless Cluster HTTP and WebSocket router
  neha-supervisor-docker/  Docker Worker lifecycle Supervisor (Local and Standalone)
  neha-supervisor-k8s/     Kubernetes Worker lifecycle Supervisor
  neha-computer/  the resident Computer; its `daemon` feature builds the `neha-worker` image binary
  neha-app/       the `neha` binary: serve, computer, supervisor, and the CLI subcommands
  neha-wire/      generates the client's TypeScript wire types
apps/
  desktop/        the Electron shell, outside the core workspace
  android/        the Capacitor shell, outside the core workspace
ui/               the Solid client shared by Web, desktop, and Android, outside the core workspace
deploy/           the container and Cluster deployments: Compose files, Dockerfiles, and Kubernetes manifests
docs/             user-facing guidance
eng/              engineering practices
scripts/          verification tools
specs/            product contracts
```

The repository root is a virtual manifest: the root `Cargo.toml` declares the members and the shared settings, and each crate lives under `crates/`. `just ci` covers the core workspace, the browser client, the desktop shell, and the deployment checks; the Android shell has its own recipes.

The Android shell keeps the Capacitor bridge on its bundled address and error pages. The Space is user-supplied content and runs in a plain `WebView` with no JavaScript interface; the two share Android's cookie jar, and a provider sign-in gets one temporary plain `WebView` so its bind nonce and callback stay in one browser. This is the shell's native security boundary, not a UI preference.

Within `crates/neha-space`, modules follow a target five-tier Feature-Sliced Design layering (`shared` → `upstream` → `bot` → `board` → `app`) matching the unidirectional context map in [CONTEXT.md](../CONTEXT.md#relationships):

- **`shared`**: Unified database execution (`db`), Record storage (`store`, `commit`, `state`, `projection`, `entities`, `schema`), Control Plane seams (`seam`), lock ordering (`locks`), secrets/blobs/config, and observability (`diagnostics`, `metrics`).
- **`upstream`**: Bounded contexts ordered below `bot`, `board`, and `app`: Messaging (`conversation`), Computer (`computer`, `computer_link`, `ssh`, `screens`, `remote`, `workers`), Model access (`model`), Billing (`billing`, `compute_meter`), Vault (`vault`), and Plugin/MCP re-exports from `neha-mcp`.
- **`bot`**: Bot execution, Runs, Memory, Approvals, Questions, and Automations (`bot`).
- **`board`**: Board access rules and the single commit-time policy reactor (`board::commit_reactor`) installed on `ProjectedStore`, which derives `TaskStateChanged` drafts atomically from Run lifecycle events inside the write lock so `bot`, `vault`, `dispatch`, and `screens` never depend on `board`.
- **`app`**: Cross-context coordinators (`dispatch`), command routing (`commands`), and the HTTP/WebSocket server (`server`, `space`).

Known implementation gaps against this target layering remain where runtime loops or command-plane helpers are tightly coupled: `workers` and `screens` hold `SpaceServer` (and `workers` calls `bot::run::fail_queued_runs_on_computer` / `fail_runs_on_computer`); `billing` wakes `workers` on balance changes; `bot` invokes command-plane helpers (`commands`, `server`), including Board tools and `commands::schedule_group`; and `config` validates defaults against `catalog`/`package_index`.

The Control Plane crate (`neha-host`) sits strictly above `neha-space` and organizes its code into five top-level modules (`auth`, `store`, `postgres`, `control_plane`, `runtime`) plus offline migration (`migrate`). `control_plane` owns Accounts, Sessions, keys, directory cache, Providers, credits, and root-domain routes, and never names `SpaceServer`, `HostedSpace`, `OpeningSpace`, or `DeploymentRuntime`. `runtime` implements the narrow seams in `neha_space::seam` and drives Space lifecycle through `neha_space::OpeningSpace` and `neha_space::HostedSpace`. PostgreSQL Host schema DDL, `migrate-schema`, and `PostgresAuthState` live in `neha-host`, so `neha-space` carries no `neha-host`, `neha-host-api`, `neha-gateway`, `webauthn-rs`, or `argon2` dependencies.

Within `ui/src` the client keeps Feature-Sliced Design's minimal layers, `app/`, `pages/`, and `shared/`, and adds a layer only when code earns one. The app model owns the connection: `app/model/record.ts` holds the one WebSocket subscription, the cursor it resumes from, snapshot replay, calibration coalescing, the workspace load, and the session reset; `app/model/session.ts` and `app/model/route.ts` own the session and the route, and the route owns the five cross-page refresh signals. A page owns its runtime and reaches the shell only through what the shell hands it: the Chat runtime keeps the record-event fold — the per-kind routing of `RecordEvent`, calibration's reads, the raising of the refresh signals, and the fold for Chats, Groups, Runs, Cards, and the Composer — while Bot page generations and pure display selectors have their own model modules. Settings sections are focused modules inside the Settings page slice; test fixtures remain under `ui/src/test/`. [ui/README.md](../ui/README.md) states the layers, the import rules, and each page's `index.ts` as its public API.

## Adding a crate

A crate owns one capability. Add one when a capability needs a dependency set, a failure domain, or a build target that an existing crate cannot own. A line count does not justify a crate.

Cluster-only infrastructure follows this rule: the Kubernetes Supervisor (`kube-rs`) belongs in its own workspace crate (`neha-supervisor-k8s`) so `neha-space` never links Kubernetes API clients or holds Kubernetes RBAC, and the PostgreSQL backend sits behind an optional `postgres` feature excluded from Local desktop builds.

Each crate inherits `version`, `edition`, `rust-version`, `license`, and `publish` from `[workspace.package]`, and enables the shared lints with `[lints] workspace = true`.

Shared dependency versions are declared once in the root `[workspace.dependencies]` table. A crate then writes `foo.workspace = true`.

## Dependencies and toolchain

- Rust, pinned by [`rust-toolchain.toml`](../rust-toolchain.toml); [Building and verification](../docs/building.md) states the requirements.
- Every dependency's license must be compatible with GPL-3.0-only.
- A configuration file or manifest Neha owns is TOML. A file a standard defines keeps that standard's format.

## Container and Cluster deployment

A Standalone Hosted Deployment can run in Docker containers on one host. A Space container keeps no bwrap and no Docker socket; the Rust Docker Supervisor creates one Worker per Hosted Computer, and each connects out over the Computer channel. Each image carries only its own binary: the Space image runs `neha`, the Supervisor image runs the `neha-supervisor-docker` binary from the `neha-supervisor-docker` crate, and a Worker image runs the `neha-worker` binary from `neha-computer`'s default-off `daemon` feature (linked as `neha` for a Bot's shell commands). The desktop app still runs one `neha` binary and reaches the same Supervisor through `neha supervisor`, which parses the same settings and runs the same stop path as the container binary. [Container deployment](container-deployment.md) states the Standalone Docker topology, trust boundaries, storage, and lifecycle.

A Cluster Hosted Deployment runs its Control Plane and partitioned single-writer Space Virtual Actors behind `neha-gateway`, backed by PostgreSQL, S3, a deployment KEK, and a `kube-rs` Supervisor managing Workers in an isolated namespace. [Space](../specs/space/design.md#cluster-routing) and [Computer](../specs/computer/design.md#lifecycle) state the Cluster contracts. A Local Space may optionally pair with its own local Docker Supervisor (`neha-supervisor-docker`) to run isolated Hosted Computer Workers on the User's machine, while a Local Computer always stays outside containerized shapes.

## Cross-cutting conventions

- Every long-lived connection carries an application-level heartbeat, because proxies drop idle connections.
- Diagnostics do not leave the Space's machine by default; they are JSON events on stderr whose catalog and privacy rules live in [diagnostics](diagnostics.md).
- Each individual Space is sized for one authoritative process; Cluster deployments scale horizontally by sharding Spaces across Pods, scaling stateless Control Plane replicas, and scheduling Workers across nodes.
- Standalone upgrades run versioned in-place migrations and promise an upgrade from the previous release only; Cluster upgrades run expand-and-contract pre-upgrade migrations with rolling Pods and adjacent-version Worker compatibility.
- A Standalone backup copies the Control Plane state, every Space home, Workspace roots, and File store objects from a consistent database snapshot; a Cluster backup uses native PostgreSQL and S3 snapshots alongside the deployment key-encryption key.

## Where a rule lives

| Topic | Behavior | Boundaries and invariants |
| --- | --- | --- |
| Space | [product](../specs/space/product.md) | [design](../specs/space/design.md) |
| Bot | [product](../specs/bot/product.md) | [design](../specs/bot/design.md) |
| Computer | [product](../specs/computer/product.md) | [design](../specs/computer/design.md) |
| Identity | [product](../specs/identity/product.md) | [design](../specs/identity/design.md) |
| Vault | [product](../specs/vault/product.md) | [design](../specs/vault/design.md) |
| Plugin | [product](../specs/plugin/product.md) | [design](../specs/plugin/design.md) |
| Model | [product](../specs/model/product.md) | [design](../specs/model/design.md) |
| Billing | [product](../specs/billing/product.md) | [design](../specs/billing/design.md) |
| CLI | [product](../specs/cli/product.md) | [design](../specs/cli/design.md) |
| Board | [product](../specs/board/product.md) | [design](../specs/board/design.md) |
| Library | [product](../specs/library/product.md) | |
| Messaging | [product](../specs/messaging/product.md): [chat](../specs/messaging/chat/product.md), [group](../specs/messaging/group/product.md), [message](../specs/messaging/message/product.md), [notification](../specs/messaging/notification/product.md), [search](../specs/messaging/search/product.md) | [group design](../specs/messaging/group/design.md) |
| Client | [product](../specs/client/product.md) | [design](../specs/client/design.md), [design system](../specs/client/design-system.md) |

## Ownership

One module owns each rule. An adapter may translate between models, but a second copy of a rule is a defect.

This page records the engineering shape; `specs/` records behavior and boundaries. When the two disagree, the specification is authoritative, and this page is corrected in the same change.
