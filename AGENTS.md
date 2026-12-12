# Agent Instructions

## Project

Neha is a Rust workspace. Product scope lives in [specs/](specs/); the domain analysis and its language live in [CONTEXT.md](CONTEXT.md).

- [specs/](specs/) — product contracts: observable behavior, boundaries, invariants.
- [docs/](docs/README.md) — user-facing guidance.
- [eng/](eng/) — engineering practices: [architecture](eng/architecture.md), [testing](eng/testing.md), [documentation language](eng/documentation-language.md).
- [CODING_STANDARDS.md](CODING_STANDARDS.md) — reviewer judgment rules.

## Engineering

- Follow KISS and YAGNI. Reuse existing boundaries and dependencies.
- Keep each rule in one authoritative implementation.
- Preserve observable behavior and public contracts.
- Require measured evidence for numerical and performance claims.
- Keep plans, research, probes, logs, build artifacts, session state, and every other transient artifact outside the repository, ignored or not; durable non-contract conclusions go in the relevant Issue or pull request.
- Before adding or changing a test, read [eng/testing.md](eng/testing.md).
- For UI work, read [design-system.md](specs/client/design-system.md) for the design language, [product.md](specs/client/product.md) for behavior, and [design.md](specs/client/design.md) for technical boundaries; exact visual values live in [tokens.css](ui/src/shared/styles/tokens.css).

## Verification

- Use the commands in [Justfile](Justfile); dependencies are listed in [docs/building.md](docs/building.md).
- Probe local capabilities with `just doctor --json`, sync generated files with `just codegen`, auto-format with `just fix`, and iterate with `just ci-changed`.
- Keep custom `CARGO_TARGET_DIR` directories outside the repository when running parallel worktrees.
- Before handing off code, run `just ci` and report its result.
- Exercise changed behavior through the real entry point (for example `just smoke` for server/UI flows), and report failures, environment limits, and the scope of the evidence.
