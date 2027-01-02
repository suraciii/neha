# Agent Instructions

## Project

Neha is a Rust workspace. Human-ratified product context (vision, user stories, domain charters, taste) lives in [specs/](specs/); the domain model and ubiquitous language live in [CONTEXT.md](CONTEXT.md).

- [specs/](specs/AGENTS.md#topic-index) — slow-variable product context and authoring rules; default PRs do not edit `specs/`.
- [docs/](docs/README.md) — user-facing product documentation and [authoring rules](docs/AGENTS.md).
- [eng/](eng/) — engineering practices: [architecture](eng/architecture.md), [context engineering](eng/context-engineering.md), [feature lifecycle](eng/feature-lifecycle.md), [testing](eng/testing.md), [documentation language](eng/documentation-language.md).
- [CODING_STANDARDS.md](CODING_STANDARDS.md) — reviewer judgment rules.

## Engineering

- Follow KISS and YAGNI. Reuse existing boundaries and dependencies.
- Keep each rule in one authoritative implementation.
- Preserve observable behavior and public contracts.
- Require measured evidence for numerical and performance claims.
- Keep plans, research, probes, logs, build artifacts, session state, and every other transient artifact outside the repository, ignored or not; durable non-contract conclusions go in the relevant Issue or pull request.
- Before adding or changing a test, read [eng/testing.md](eng/testing.md).
- For product design, Bot capabilities, prompts, tools, Skills, Memory, or compaction, read [eng/context-engineering.md](eng/context-engineering.md).
- When proposing a new feature, splitting unfinished work across pull requests, or changing a feature flag, read [eng/feature-lifecycle.md](eng/feature-lifecycle.md).
- For Web UI or user-facing copy work, read [design-system.md](specs/client/design-system.md), [client](specs/client/README.md), and [tokens.css](ui/src/shared/styles/tokens.css); for Electron or Android shell work, read [desktop.md](specs/client/desktop.md) or [android.md](specs/client/android.md) in addition to [design-system.md](specs/client/design-system.md) and [tokens.css](ui/src/shared/styles/tokens.css).

## Rule to enforcer

Push every repeatable check as high up the deterministic pyramid as it will go (types -> static checks -> tests -> prose). When a mistake repeats without an enforcer, add one in the same PR; once the architecture makes a mistake impossible, delete its rule.

| Rule | Enforcer |
| --- | --- |
| Workspace 3-layer metadata/matrix/naming, `domain` `engine` `tokio`/I/O purity, transitive heavy-I/O purity, normal `sqlx` crate boundary, `events` table read allowlist, `control_plane`/`board`/`vault`/`neha_bot` isolation, `neha-space` 3-tier layering, `commands::<domain>` cross-import fence | `just check-arch`, `just check-arch-metadata` (`scripts/check_arch.py`) |
| No new unkeyed mutable global test statics, production test-cfg timing/durability/security-cost splits, `.send()` on dropped-receiver `watch::channel` senders, raw PostgreSQL advisory lock literals outside `neha-sql::advisory_locks`, or PostgreSQL/SQLx `[dev-dependencies]` | `just check-test-hygiene` (`scripts/check_test_hygiene.py`) |
| Rust <-> TypeScript wire type parity | `just wire-types` (`crates/neha-wire`) |
| UI FSD boundaries, visual/mobile floors, WCAG contrast, icon/font integrity, dynamic `--card-surface`/focus/`forced-colors` guards, zero native `title=` tooltips, explicit submit `variant` | `just ui-check` (`steiger`, `styleInvariants.test.ts`, `styleAudit.test.ts`, `theme.test.ts`, `font.test.ts`, `Icon.test.ts`) |
| Desktop preload bridge allowlist per page kind | `just desktop-check` (`apps/desktop/test/preload.test.js`) |
| No leaked temporary paths from Rust or desktop test suites | `just test`, `just desktop-check` (per-run `TMPDIR` zero-leak gate) |
| Windows-reserved names and case-insensitive module collisions | `just check-windows-paths` (`scripts/check_windows_paths.py`) |
| No new raw secret CLI flags; built-in tool naming and `NotUndoable` contract | `neha-app` `cli::tests`, `neha-loop` `tools`, `neha-bot` `approval` |
| Feature flag registry metadata, stage-free keys, `force_off` veto, and client fail-closed / `LAB_COPY` filtering | `neha::flags` tests (`just test`), `ui/src/shared/lib/flags/index.test.ts` (`just ui-check`) |
| Core security, redaction, billing, path-fence, OIDC, and state-replay invariants | Workspace `proptest` suites (`just test`) |
| Cluster lease/fencing/epoch/purge and Board claim-chain settlement invariants | Exhaustive BFS models (`crates/neha-space/src/formal_models.rs`, `just test`) |
| Historical persisted event & SQL projection backward compatibility (append-only golden fixtures) | `crates/neha-record/src/entities/tests.rs`, `crates/neha-record-sql/src/store/projected_tests.rs` (`just test`) |
| Dependency licenses, advisories, single-wrapper bans, and `unsafe_code = "forbid"` | `cargo deny check` (`deny.toml`), `cargo clippy -- -D warnings` |
| Spec and product-doc hygiene, links, domain terms, and anti-code-cache budgets | `just check-specs` (`scripts/check_specs.py --strict`) |
| Chinese user-facing terminology, glossary, and new-copy checklist | [docs/AGENTS.md](docs/AGENTS.md#translations-simplified-chinese), `just ui-check` (`i18n.test.ts`), `just check-specs` |

## Verification

- Use the commands in [Justfile](Justfile); dependencies are listed in [docs/building.md](docs/building.md).
- Probe local capabilities with `just doctor --json`, sync generated files with `just codegen`, auto-format with `just fix`, and iterate with `just ci-changed`.
- Keep custom `CARGO_TARGET_DIR` directories outside the repository when running parallel worktrees.
- Before handing off code, run `just ci` and report its result.
- Exercise changed behavior through the real entry point (for example `just smoke` for server/UI flows), and report failures, environment limits, and the scope of the evidence.
- For live feature verification and feature-to-code entry points, use [verify-neha](.agents/skills/verify-neha/SKILL.md) and its [feature map](.agents/skills/verify-neha/features/README.md).
- For preparing a release or drafting release notes, use [release-neha](.agents/skills/release-neha/SKILL.md) and [eng/release.md](eng/release.md).
- For UI changes or substantial cross-layer PRs, when `gh pr-artifact` is available and authorized, publish review evidence to the PR's Artifacts tab (using the `gh-pr-artifact` skill when installed). Confirm the pushed PR head SHA matches the tested commit before publishing. Use stable names (`Verification`, `Visual Diff`, `Code Tour`, `Review`), prefer Markdown, and keep any `embedded_html` artifact to static HTML and CSS only. Keep the PR description concise and self-contained whether or not artifacts are published.
