# Product documentation rules

`README.md`, `README.en.md`, and `docs/` are user-facing product documentation written for people installing, using, and operating a published release of Neha. Shared prose style rules live in [documentation language](../eng/documentation-language.md); domain terms live in [CONTEXT.md](../CONTEXT.md); slow-variable product contracts live in [specs/](../specs/AGENTS.md).

## Audience and scope

Apply one test before adding a sentence to `README.md`, `README.en.md`, or `docs/`:

> Does a person using or operating a published release of Neha need this to accomplish a task or understand a boundary?

| Keep in `docs/`, `README.md`, and `README.en.md` | Keep out of `docs/`, `README.md`, and `README.en.md` |
| --- | --- |
| How to install, configure, use, back up, upgrade, and troubleshoot current capabilities | Internal database schema numbers, wire protocol or channel numbers, and internal SQL table or index names |
| Plain-language compatibility rules (for example: back up before upgrading, no downgrade, keep components on the same release) | Historical migration diffs, removed CLI flags, legacy directory layouts, and removed UI tabs |
| Published CLI commands (`neha ...`) and release artifacts | Developer build paths (`target/debug/neha`) and internal milestone names (`P1`) |
| Honest security boundaries, privacy disclosures, and known limitations | Transient release-state phrasing (`in this build`, `first public preview`, `before this change`) |

## Authoring rules

- **Describe the current product.** Write how Neha works today in present tense. Release-specific changes, breaking changes, and one-time upgrade notices belong in [CHANGELOG.md](../CHANGELOG.md) and GitHub Releases, not permanent guides.
- **State behavior, not storage or wire internals.** Explain what happens for users and operators without exposing internal schema versions, protocol numbers, channel versions, or internal database table/index names (only PostgreSQL role-grant or DBA troubleshooting snippets may name tables when operators must run SQL directly).
- **Use shared domain terms.** Follow [CONTEXT.md](../CONTEXT.md) and avoid its `_Avoid_` aliases (such as `remote Space` instead of `Hosted Space`, or `private Chat` instead of `Chat`).
- **Write for published installs.** Use `neha ...` in examples. Keep source-build, toolchain, and test-gate instructions in [Building and verification](building.md) and the Development section of [README.md](../README.md) and [README.en.md](../README.en.md).
- **Keep active prose in English in canonical guides.** Wrap localized literal examples (such as WeChat reply keywords like `同意`) in inline code spans; language-switcher links pointing to `README.md` or `docs/zh-CN/` are allowed.
- **Add new guides to the index.** Every new file under `docs/` belongs in the appropriate user-journey section of [docs/README.md](README.md).

## Translations (Simplified Chinese)

- **Bilingual README and translated guides.** `README.md` is Simplified Chinese paired with English `README.en.md`; for guides under `docs/`, `docs/*.md` are authoritative in English and `docs/zh-CN/*.md` mirror them for Simplified Chinese readers. Do not translate `specs/`, `CONTEXT.md`, `eng/`, `SECURITY.md`, or `docs/AGENTS.md`.
- **Match filenames and UI terminology.** Every `docs/zh-CN/<name>.md` must correspond to an existing `docs/<name>.md`. Match Neha's Simplified Chinese UI labels in `ui/src/shared/i18n/messages/zh/`: keep `Space`, `Bot` (`主 Bot`, `Bot 模板`), and `MCP` in English; use `看板` (`Board`), `群聊`/`群组` (`Group`), `任务` (`Task`), `页面` (`Page`), `凭证库` (`Vault`), `审批` (`Approval`), `电脑` (`Computer`), `自动化` (`Automation`), `记忆` (`Memory`), `准则` (`Guideline`), `技能` (`Skill`), `插件` (`Plugin`), `直连访问` (`Direct Access`), and `中继` (`Relay`).
- **Keep commands and identifiers verbatim.** Never translate CLI commands, flags, environment variables, configuration keys, or file paths.
- **Keep translations in sync.** When updating `README.md`, `README.en.md`, or any English guide that has a `docs/zh-CN/` mirror, update its counterpart in the same PR.

## Enforcement

`just check-specs` (`scripts/check_specs.py --strict`) enforces links, anchors, heading structure, lowercase modals, English prose on canonical English guides (`docs/*.md` and `README.en.md`), mirror parity for `docs/zh-CN/`, and forbidden build-path, schema/protocol-version, internal-table, and transient-phrasing patterns on `README.md`, `README.en.md`, and `docs/`.
