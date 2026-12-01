# Architecture

This page states the shape of Neha: what runs where, how the parts talk, and where each rule is enforced. [specs/](../specs/) states behavior and boundaries; [Ownership](#ownership) states which one wins.

## Forms and processes

Neha is one Rust codebase assembled by form. The Space is the server: it holds the record and is its only writer. Everything else is a client of the Space or an executor for a Bot.

| Form | Processes | How it reaches the Space |
| --- | --- | --- |
| Server, `neha serve` | The Space | Listens on loopback; a TLS proxy presents its origin |
| Desktop app | An Electron shell, a `neha serve` child for a Local Space, and a `neha computer` child for a Local Computer | The window loads the Local Space or a Hosted Space; closing the window hides the app, and a Local Space keeps running unless the User set the app to exit |
| Web | None | Any browser; the Space serves the complete client |
| Android app | A Capacitor shell | Connects to a Space; the same UI runs in the system WebView |
| CLI, `neha <command>` | A client | The command surface |
| Local Computer | `neha computer`, a resident process on a machine a User controls | An outbound connection it initiates |
| Hosted Computer worker | One worker process in a container on the Space's machine, in the container deployment | An outbound Computer channel it initiates |
| Hosted Space | The Space on a server, run by the User or Neha | The same as a server |
| Supervisor | A container-deployment control process | Internal HTTP from the Space; never public |

A Space runs as a Local Space or a Hosted Space; the contract is the same. [Space](../specs/space/product.md) states the deployment behavior. A Hosted Computer runs in the Space process when the Space is local or the deployment is not containerized, and in a worker container for the container deployment. [Container deployment](container-deployment.md) states that shape.

```text
  CLI, Web, desktop window, Android
                 │  one WebSocket each, files over HTTP
                 ▼
   ┌──────────────────────────────────────────┐      Model providers
   │ Space: command surface, record, plugins, │ ──►  one adapter per protocol
   │ approval gate, MCP client, SQLite        │ ──►  MCP servers: tools
   └──────────────────────────────────────────┘
        │                     ▲
        │ bytes of Files      │ outbound HTTPS,
        ▼                     │ one WebSocket per screen
   local directory or         a Local Computer, or a Hosted Computer worker
   one S3 bucket prefix       in the container deployment
```

The built-in Bot loop runs inside the Space and acts as a Bot through the command surface. [Bot](../specs/bot/design.md) states where work runs. A containerized Hosted Space uses the same Computer channel for a worker; [Container deployment](container-deployment.md) states that topology.

A Local Space signs its first User in through a secret that the desktop shell creates for one launch and hands to the `neha serve` child over a pipe. A Hosted Space prints an invitation link for its first User. [Identity](../specs/identity/product.md) covers both.

## Four planes

Neha's clients, its Computers, Model providers, and MCP servers talk to the Space on four planes that never share a connection.

### Command surface

The command surface carries typed commands and events between the Space and each client, GUI, CLI, or Bot, over one WebSocket; files travel over HTTP. [CLI](../specs/cli/design.md) states the Laws, including versioning and capability negotiation.

The Rust types are the single source of the client's wire types. [`crates/neha-wire`](../crates/neha-wire/src/main.rs) writes them into [`ui/src/generated`](../ui/src/generated), [`ui/src/shared/api/wire/wire.ts`](../ui/src/shared/api/wire/wire.ts) re-exports them under the names the client reads, and `just wire-types` in `just ci` fails when the committed files drift. A wire change starts in Rust; the generated files are not edited by hand.

### Computer channel

A Computer connects out and listens on no network port. Control and data share one HTTPS connection, and each screen is its own outbound WebSocket. [Computer](../specs/computer/design.md) states the Laws.

### Model access

The built-in loop's Model calls leave from the Space, never from a Computer. One thin adapter serves each protocol, OpenAI Chat Completions, OpenAI Responses, or Anthropic Messages, and a provider-neutral vocabulary sits between the adapters and the Bot loop. [Model](../specs/model/design.md) states the Laws.

### Tool access

Calls to an MCP server leave from the Space too, with a credential from the Vault that never reaches a Computer or a Bot. A `stdio` server runs in its own process on the Space's machine, inside bubblewrap on Linux; a Windows Space runs one only when its operator allows an unsandboxed server. [Plugin](../specs/plugin/design.md) states the Laws.

## Record and storage

SQLite is the source of truth. The record is an append-only log plus projections, and each Space has one local home directory. File bytes live in a store the operator configures: a directory in that home, or one prefix of an S3-compatible bucket.

Each Hosted Computer keeps one Workspace root in the home at `workspaces/<computer-id>`, and each Bot works in its own directory at `workspaces/<computer-id>/<bot-id>`. Several Bots may share one Hosted Computer, each in its own directory.

A containerized Hosted Space mounts that home from the host. Each Hosted Computer worker mounts only the Workspace root it serves, and the Bots that share the Computer share that root. [Space](../specs/space/design.md) states the invariants and [Container deployment](container-deployment.md) states the mount layout.

## Plugin kernel

The [Kernel](../CONTEXT.md) is fixed. Everything else registers on a seam, which is one Rust trait and a registry. A Plugin is built in, an installed package that follows Agent Plugins, or an MCP server added directly; installing a package runs no code. [Plugin](../specs/plugin/design.md) states the seams, the package, and what an installed Plugin can write.

## Where authority is enforced

Two gates govern a Bot's actions: the Computer's owner grants what it can do, and the User it acts for approves each action that needs an approval, including a tool an MCP server gives. [Bot](../specs/bot/design.md) states which text is an instruction and which is data. [Space](../specs/space/design.md) states what the Space checks before it authenticates a request.

## Repository layout

```text
crates/
  neha/           domain, record, and command-surface types; no I/O
  neha-loop/      the built-in Bot loop
  neha-space/     the server: HTTP, command surface, storage, MCP client
  neha-computer/  the resident Computer
  neha-app/       the `neha` binary: serve, computer, and the CLI subcommands
  neha-wire/      generates the client's TypeScript wire types
apps/
  desktop/        the Electron shell, outside the core workspace
  android/        the Capacitor shell, outside the core workspace
ui/               the Solid client shared by Web, desktop, and Android, outside the core workspace
docs/             user-facing guidance
eng/              engineering practices
scripts/          verification tools
specs/            product contracts
```

The Android shell sits outside the core workspace as well. The repository root is a virtual manifest: the root `Cargo.toml` declares the members and the shared settings, and each crate lives under `crates/`. `just ci` covers the core workspace only.

The Android shell keeps the Capacitor bridge on its bundled address and error pages. The Space is user-supplied content and runs in a plain `WebView` with no JavaScript interface; the two share Android's cookie jar, and a provider sign-in gets one temporary plain `WebView` so its bind nonce and callback stay in one browser. This is the shell's native security boundary, not a UI preference.

Within `ui/src` the client keeps Feature-Sliced Design's minimal layers, `app/`, `pages/`, and `shared/`, and adds a layer only when code earns one; [ui/README.md](../ui/README.md) states the import rules. The chat page owns its model, its state and the surface it renders, including the approval, Run, Card, Computer and screen rules its components read, and the library page owns the Integrations and Skills surfaces with their lists, commands, browse pages and server sign-in. The shell keeps the connection, the session and the route. The roster shell and the shell's UI live in `app/shell`; each remaining surface owns its page slice (`pages/settings`, `pages/search`, `pages/setup`, `pages/desktop-launcher`, `pages/spaces`), and the transitional `components/` and `lib/` directories are gone. The chat page owns its runtime in `pages/chat/model/runtime.ts` (conversations, runs and the following machinery, the record-event fold, waiting cards, vault reads, the Bot page with its owner-only sharing writes and read-only shared reads, rules/memories and the chat display selectors); the app shell creates it with the stores, the route and the session it owns and reaches the chat only through the object it returns. `app/model/session.ts` owns the session lifecycle (boot, enter, leave, the connection's refusal handler) and `app/model/route.ts` owns the route (view and surfaces, phone history and restore, viewport, shortcuts, focus handbacks, window title); `App.tsx` is the composition root that creates route → chat runtime → session and renders the shell over them. Each page's `index.ts` is its public API (the page component, its root types and the runtime factory); `shared/api` exposes the transport through its segment index and each `shared/lib` module keeps a folder index (Steiger enforces these boundaries in `just ci`). `shared/lib/session/session.ts` carries the session cursor/refusal helpers both the shell and the chat runtime need, so no page imports `app/`.

## Adding a crate

A crate owns one capability. Add one when a capability needs a dependency set, a failure domain, or a build target that an existing crate cannot own. A line count does not justify a crate.

Each crate inherits `version`, `edition`, `rust-version`, `license`, and `publish` from `[workspace.package]`, and enables the shared lints with `[lints] workspace = true`.

Shared dependency versions are declared once in the root `[workspace.dependencies]` table. A crate then writes `foo.workspace = true`.

## Dependencies and toolchain

- Rust, pinned by [`rust-toolchain.toml`](../rust-toolchain.toml); the MSRV is 1.94; edition 2024.
- Every dependency's license must be compatible with GPL-3.0-only.
- A configuration file or manifest Neha owns is TOML. A file a standard defines keeps that standard's format.

## Container deployment

A Hosted Space can run in a container instead of directly on its machine. The Space container keeps no bwrap and no Docker socket; a Supervisor creates one worker container per Hosted Computer; each worker connects out over the Computer channel. [Container deployment](container-deployment.md) states the topology, trust boundaries, storage, and lifecycle. A Local Space and a Local Computer stay outside this shape.

## Cross-cutting conventions

- Every long-lived connection carries an application-level heartbeat, because proxies drop idle connections.
- Diagnostics do not leave the Space's machine by default; they are JSON events on stderr whose catalog and privacy rules live in [diagnostics](diagnostics.md).
- Design scale is one machine, one Space process, and the Hosted Computer workers on it; a Space serves hundreds of Users and Bots.
- An upgrade runs versioned migrations after an automatic backup and promises an upgrade from the previous release only.
- A backup copies the Space home, including each Hosted Computer's Workspace root under `workspaces/<computer-id>`, and the objects of its File store, starting from a consistent database snapshot. A restore on another machine also takes the Vault's master key.

## Where a rule lives

| Topic | Behavior | Boundaries and invariants |
| --- | --- | --- |
| Space | [product](../specs/space/product.md) | [design](../specs/space/design.md) |
| Bot | [product](../specs/bot/product.md) | [design](../specs/bot/design.md) |
| Computer | [product](../specs/computer/product.md) | [design](../specs/computer/design.md) |
| Identity | [product](../specs/identity/product.md) | [design](../specs/identity/design.md) |
| Plugin | [product](../specs/plugin/product.md) | [design](../specs/plugin/design.md) |
| Model | [product](../specs/model/product.md) | [design](../specs/model/design.md) |
| CLI | [product](../specs/cli/product.md) | [design](../specs/cli/design.md) |
| Board | [product](../specs/board/product.md) | |
| Messaging | [chat](../specs/messaging/chat/product.md), [group](../specs/messaging/group/product.md), [message](../specs/messaging/message/product.md), [notification](../specs/messaging/notification/product.md), [search](../specs/messaging/search/product.md) | |
| Client | [product](../specs/client/product.md) | [design](../specs/client/design.md) |

## Ownership

One module owns each rule. An adapter may translate between models, but a second copy of a rule is a defect.

This page records boundaries. `specs/` records behavior. When the two disagree, the specification is authoritative, and this page is corrected in the same change.

## See also

- [Documentation language](documentation-language.md).
- [Test architecture](testing.md).
- [Product contracts](../specs/).
