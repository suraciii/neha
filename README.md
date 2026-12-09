# Neha

A Rust workspace. [specs/VISION.md](specs/VISION.md) defines the product vision, and [CONTEXT.md](CONTEXT.md) defines its language.

This repository holds the product contracts, the engineering practices, and the code that implements them: the core crates, the desktop and Android shells, and the browser client.

## Layout

| Path | Contents |
| --- | --- |
| `crates/` | The core Rust workspace; [Architecture](eng/architecture.md#repository-layout) states what each crate owns |
| `apps/` | The Electron desktop shell and the Capacitor Android shell; both are outside the core Rust workspace |
| `ui/` | The Solid browser client the Space serves |
| `deploy/` | The container and Cluster deployments: Compose files, Dockerfiles, and Kubernetes manifests |
| `specs/` | Product contracts: observable behavior, boundaries, invariants |
| `docs/` | User-facing guidance |
| `eng/` | Engineering practices |
| `scripts/` | Verification tools |
| `.github/` | CI workflow and contribution templates |

## Build

[Building and verification](docs/building.md) lists the requirements and commands. `just ci` is the gate, and `just verify <directory>` runs it and retains the evidence outside the repository.

## Quick start

[Quick start: chat with a Bot](docs/quickstart.md) runs a Space, joins as the Space Owner, connects a Provider, and chats with a Bot. [Let a Bot work on its Computer](docs/tools.md) shows the shell and file tools in the Bot's directory inside its Workspace.

## Documentation

[specs/](specs/) holds the product contracts. [CONTEXT.md](CONTEXT.md) defines the domain language. [docs/README.md](docs/README.md) lists the guides. [Architecture](eng/architecture.md), [testing](eng/testing.md), [documentation language](eng/documentation-language.md), and [coding standards](CODING_STANDARDS.md) cover engineering practices.

## License

Neha is licensed under the [GNU General Public License v3.0](LICENSE), identified as `GPL-3.0-only`.
