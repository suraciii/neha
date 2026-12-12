# Architecture

This page states the shape of Neha: what runs where, how the parts talk, and where each boundary is enforced. [specs/](../specs/) states behavior and boundaries; [Ownership](#ownership) states which one wins.

## Forms and processes

Neha is one Rust codebase running as a Control Plane (identity, credentials, Space directory, Deployment credit/compute policy) and one or more Space runtimes (each the sole writer of its Record).

| Form | Processes | How it reaches the Deployment |
| --- | --- | --- |
| Server, `neha serve` | Control Plane and one or more Space runtimes | Loopback, or an HTTPS origin behind a TLS proxy |
| Desktop app | Electron shell, `neha serve` (Local), and `neha computer` | Loads Local or Hosted Space; closing hides to tray unless configured to quit |
| Web / Android | None / Capacitor shell | Browser or system WebView (no JS bridge on Space pages) |
| CLI, `neha <command>` | Client | Control Plane HTTP for accounts; Space command surface for work |
| Local Computer | `neha computer` | Outbound Computer channel initiated from the machine |
| Worker | One `neha-worker` per Hosted Computer (Docker or Kubernetes) | Outbound Computer channel initiated from the container or Pod |
| Gateway | `neha-gateway` (Cluster stateless HTTP/WS proxy) | Routes Control Plane traffic to host handlers and Space traffic to owner Pods |
| Supervisor | `neha-supervisor-docker` or `neha-supervisor-k8s` | Internal HTTP + monotonic epoch from Space; never public |

Three topologies compose with two address modes (`SingleOrigin` for single-Space Deployments; `Subdomain` for multi-Space Deployments):

| Topology | Control Plane DB | Space DB and File store | Keys | Single-writer ownership | Worker runtime |
| --- | --- | --- | --- | --- | --- |
| Local | SQLite (`$NEHA_HOME/host/`) | SQLite per Space; local dir or S3 | One master key per Space | Space file lock | `bubblewrap` or local Docker Supervisor |
| Standalone | SQLite or PostgreSQL | Per-Space DB; local dir or S3 | One master key per Space (optional KEK) | File lock or PostgreSQL lease | `bubblewrap` or Docker Supervisor ([Container deployment](container-deployment.md)) |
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

In Cluster topology, `neha-gateway` routes behind a TLS Ingress to `neha-space` (`--role all`, or split `neha-host` with `--role host`) and `neha-supervisor-k8s` manages isolated Worker Pods (`neha-workers` namespace) over internal HTTP with durable epoch fencing. See [Space Cluster design](../specs/space/cluster/design.md#cluster-routing) and [Worker Supervisor](../specs/computer/worker/design.md).

The built-in Bot loop runs in-process inside the Space; only the Bot's Computer-side shell CLI carries the run token over HTTP. See [Bot design](../specs/bot/design.md#where-work-runs).

## Four planes

Clients, Computers, Model providers, and MCP servers use four isolated planes that never share a connection:

- **Command surface**: Typed WebSocket commands and Record event stream between a Space and GUI/CLI; Files travel over HTTP. Rust types are the single source of truth (`crates/neha-wire` generates `ui/src/generated`, checked by `just wire-types`). See [Space design](../specs/space/design.md#the-command-surface).
- **Computer channel**: Local Computers and Workers dial out over HTTPS/WSS (screens use dedicated outbound WebSockets); SSH Computers are dialed by the Space. See [Computer design](../specs/computer/design.md).
- **Model access**: Model calls leave from the Space via provider-neutral adapters (OpenAI Chat Completions, OpenAI Responses, Anthropic Messages). Hosted Deployments resolve Deployment Models, credit balances, and Hosted Compute policy through `neha_space::seam`. See [Model design](../specs/model/design.md) and [Billing design](../specs/billing/design.md#admission).
- **Tool access**: MCP calls leave from the Space with Vault credentials that never reach a Computer or Bot. See [Plugin design](../specs/plugin/design.md).

## Record, storage, and extensions

- **Storage split**: Each Space owns one append-only Record database plus auxiliary billing and channel tables; File bytes and Plugin archives live in the File store (local dir or S3). Control Plane state (Accounts, Host Sessions, Deployment Provider keys sealed under `host.key`, Space credits, and stateless Cluster auth ceremonies) stays strictly outside every Space database and backup. See [Space design](../specs/space/design.md#storage) and [Channel design](../specs/channel/design.md).
- **Zero local volumes in Cluster**: Durable auxiliary state lives in the database; Hosted Computer Workspaces live under Space home locally or on per-Worker PVCs in Cluster.
- **Plugin kernel**: The [Kernel](../CONTEXT.md) uses closed static dispatch with zero dynamic runtime registries. Installed Plugins add MCP servers and Skills as data without executing code on install. See [Plugin design](../specs/plugin/design.md#extension-points).
- **Authority gates**: Computer grants, Approval/Question/Vault ownership, Model-scope rules, Member monthly limits, Deployment credit admission, and SSH guards are enforced in the Space before execution or upstream calls. See [Bot](../specs/bot/design.md), [Billing](../specs/billing/product.md), [Model](../specs/model/product.md), and [Computer](../specs/computer/design.md#ssh-computers).

## Repository layout and layering

```text
crates/
  neha/                    domain, Record, and command-surface types; zero sibling deps, no I/O
  neha-space-api/          Space projections and command response wire contracts; no I/O
  neha-host-api/           Control Plane HTTP wire contracts; no I/O
  neha-loop/               built-in Bot loop
  neha-channel/            external Chat channel protocol clients
  neha-mcp/                MCP clients, plugins, package indexes, skills, secret scrubbing
  neha-space/              Space runtime: Record, projections, Bot adapter, HTTP/WS server
  neha-host/               Control Plane: Accounts, Sessions, keys, directory, credits, migrations
  neha-gateway/            stateless Cluster HTTP/WS router
  neha-supervisor-docker/  Docker Worker Supervisor (Local and Standalone)
  neha-supervisor-k8s/     Kubernetes Worker Supervisor (`kube-rs`)
  neha-computer/           resident Computer (`daemon` feature builds `neha-worker`)
  neha-app/                `neha` CLI and server binary
  neha-wire/               TypeScript wire type generator
apps/desktop/              Electron shell (outside Cargo workspace)
apps/android/              Capacitor shell (outside Cargo workspace; Space runs in bridge-free WebView)
ui/                        Solid client shared by Web, Desktop, and Android
deploy/                    Dockerfiles, Compose, and Kubernetes manifests
docs/  eng/  scripts/  specs/
```

### Enforced boundaries

- **Rust workspace and `neha-space` 5-tier FSD (`just check-arch`)**: [`scripts/check_arch.py`](../scripts/check_arch.py) enforces crate dependency rules (`neha` zero sibling deps; `neha-space` never depends on `neha-host`, `neha-gateway`, `webauthn-rs`, `argon2`, or `kube`; `neha-computer` and Supervisors never depend on Space/Host), `neha-host::control_plane` isolation from Space runtime handles, `board` Tier-5-only access, `vault` isolation from Tier 1 / Computer / SSH / Billing / Board, and a shrinking ratchet over legacy upward edges across the 5 tiers (`// Tier 1` … `// Tier 5` in `crates/neha-space/src/lib.rs`).
- **Control Plane layering (`neha-host`)**: `control_plane` owns Accounts, Sessions, directory, Providers, and credits without touching Space runtimes; `runtime` implements `neha_space::seam` and drives Space lifecycles.
- **Browser client FSD (`just ui-check`)**: `ui/src` enforces `app -> pages -> shared` with Steiger (`ui/steiger.config.js`). See [ui/README.md](../ui/README.md).

## Adding a crate and toolchain

- Add a crate only when a capability needs an independent dependency set, failure domain, or build target (never for line count). Inherit `[workspace.package]` and `[lints] workspace = true`; share repeated deps in root `[workspace.dependencies]`.
- Rust toolchain is pinned in [`rust-toolchain.toml`](../rust-toolchain.toml) (see [docs/building.md](../docs/building.md)); dependencies must be GPL-3.0-only compatible (`cargo deny check`). Configs owned by Neha use TOML.
- Long-lived connections carry application heartbeats; diagnostics emit JSON to stderr ([diagnostics](diagnostics.md)); Standalone upgrades support N-1 in-place migrations while Cluster uses expand-and-contract rolling upgrades.

## Ownership

One module owns each rule. An adapter may translate between models, but a second copy of a rule is a defect.

This page records engineering shape; [specs/](../specs/AGENTS.md#topic-index) records behavior and boundaries. When the two disagree, the specification is authoritative and this page must be corrected in the same change.
