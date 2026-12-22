# Product documentation rules

`README.md` and `docs/` are user-facing product documentation written for people installing, using, and operating a published release of Neha. Shared prose style rules live in [documentation language](../eng/documentation-language.md); domain terms live in [CONTEXT.md](../CONTEXT.md); slow-variable product contracts live in [specs/](../specs/AGENTS.md).

## Audience and scope

Apply one test before adding a sentence to `README.md` or `docs/`:

> Does a person using or operating a published release of Neha need this to accomplish a task or understand a boundary?

| Keep in `docs/` and `README.md` | Keep out of `docs/` and `README.md` |
| --- | --- |
| How to install, configure, use, back up, upgrade, and troubleshoot current capabilities | Internal database schema numbers, wire protocol or channel numbers, and internal SQL table or index names |
| Plain-language compatibility rules (for example: back up before upgrading, no downgrade, keep components on the same release) | Historical migration diffs, removed CLI flags, legacy directory layouts, and removed UI tabs |
| Published CLI commands (`neha ...`) and release artifacts | Developer build paths (`target/debug/neha`) and internal milestone names (`P1`) |
| Honest security boundaries, privacy disclosures, and known limitations | Transient release-state phrasing (`in this build`, `first public preview`, `before this change`) |

## Authoring rules

- **Describe the current product.** Write how Neha works today in present tense. Release-specific changes, breaking changes, and one-time upgrade notices belong in [CHANGELOG.md](../CHANGELOG.md) and GitHub Releases, not permanent guides.
- **State behavior, not storage or wire internals.** Explain what happens for users and operators without exposing internal schema versions, protocol numbers, channel versions, or internal database table/index names (only PostgreSQL role-grant or DBA troubleshooting snippets may name tables when operators must run SQL directly).
- **Use shared domain terms.** Follow [CONTEXT.md](../CONTEXT.md) and avoid its `_Avoid_` aliases (such as `remote Space` instead of `Hosted Space`, or `private Chat` instead of `Chat`).
- **Write for published installs.** Use `neha ...` in examples. Keep source-build, toolchain, and test-gate instructions in [Building and verification](building.md) and the Development section of [README.md](../README.md).
- **Keep active prose in English.** Wrap localized literal examples (such as WeChat reply keywords like `同意`) in inline code spans.
- **Add new guides to the index.** Every new file under `docs/` belongs in the appropriate user-journey section of [docs/README.md](README.md).

## Enforcement

`just check-specs` (`scripts/check_specs.py --strict`) enforces links, anchors, heading structure, lowercase modals, English prose, and forbidden build-path, schema/protocol-version, internal-table, and transient-phrasing patterns on `README.md` and `docs/`.
