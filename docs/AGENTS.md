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
- **Match filenames and UI terminology.** Every `docs/zh-CN/<name>.md` must correspond to an existing `docs/<name>.md`. Match Neha's Simplified Chinese UI labels in `ui/src/shared/i18n/messages/zh/` and the glossary below. `Group` is `群组`; `Subagent` is `后台处理` in the UI and Chinese guides, while `Subagent` stays in CLI and configuration.
- **Keep commands and identifiers verbatim.** Never translate CLI commands, flags, environment variables, configuration keys, or file paths.
- **Keep translations in sync.** When updating `README.md`, `README.en.md`, or any English guide that has a `docs/zh-CN/` mirror, update its counterpart in the same PR.

### Neha Chinese glossary

| Canonical EN | `中文统一用词` | `禁用/避免词` | `适用边界` |
| --- | --- | --- | --- |
| `Space` | `Space` | `空间`, `Neha 空间` | Product entity; never localize `Space`. Disk `空间` stays only where English says disk space. |
| `Bot` | `Bot`, `主 Bot`, `Bot 模板` | — | Keep `Bot` in English in all user surfaces. |
| `MCP` | `MCP`, `MCP 服务器` | `MCP 服务` | Keep `MCP` in English; always write the full `MCP 服务器`. |
| `Chat` | `聊天` | `对话`, `私聊`, `会话`, `并行会话` | The Bot's Chat surface and `group.view.chat`; concurrent Chats are `单 Bot 并行聊天`. |
| `Conversation` | `对话` | — | Conversation content and established names such as `语音对话`, `编程对话`, `限时对话`. |
| `Group` | `群组` | `群聊` | Neha's internal collaboration Group. External WeChat or Telegram group chats are `外部群组`; never `群聊` in Chinese docs or UI. The single UI key `settings.channels.telegram.pair.instructions` may say `群聊` when it names outside group chats (aligned with `i18n.test.ts`). |
| `Thread` | `话题` | `线程`, `讨论串` | Message thread inside a Chat or Group. |
| `Task` | `任务` | — | Board Task; a Run is not a Task. |
| `Run` | `运行` | `执行`, `任务` | Noun for a Run; action and policy wording keeps `执行`. OS notifications never show `运行`. |
| `Board` | `看板`, `个人看板`, `独立看板` | `单人看板`, `独立工作空间` | `Solo Board` is `个人看板`; a standalone Board is `独立看板`. |
| `Automation` | `自动化` | `自动任务`, `定时任务`, `定时自动化任务` | Automation entity; `OwnerSchedule` policy sentences keep `定时日程`. |
| `Schedule` | `日程` | `定时任务` | Schedule noun; policy sentences may say `定时日程`. |
| `Watcher` | `监视器` | — | Watcher entity. |
| `Plan` | `计划` | — | Plan entity. |
| `Handoff` | `交接` | `移交`, `接力` | Bot-to-Bot Handoff. |
| `Transfer ownership` | `移交` | `交接` | Ownership transfer only. |
| `Approval` | `审批`; actions `允许`, `始终允许`, `拒绝`; Settings `自定义偏好`, `已保存的权限`; templates `审批规则` | `批准`, `允许规则`, `总是允许`, `审批例外` | Entity is `审批`; actions use `允许`/`拒绝`; the channel inbound keyword `总是允许` stays literal. |
| `Owner` | `所有者` | `拥有者`, `机主` | Person who owns a Bot, Board, Computer, or Space. |
| `Admin` | `管理员`, `Space 管理员` | — | Role title; capitalize `Admin` in English. |
| `Operator` | `部署管理员` | `运维管理员`, `Operator` | Deployment operator; never leave `Operator` in Chinese prose. |
| `Member` | `成员` | `用户` | Space, Group, or Board participant. |
| `User` | `用户` | `成员` | Account or system generic; not a Space, Group, or Board participant form. |
| `Account` | `账号` | `账户` | Login account. |
| `Session` | `会话`, `登录会话` | `并行会话` | Login Session (external coding agent `会话 ID` stays). |
| `Subagent` | `后台处理` (UI and Chinese guides); `Subagent` (CLI and configuration) | `子智能体`, `子代理`, `子任务` | Human UI and Chinese user guides use `后台处理`; engineering surfaces keep `Subagent`. |
| `Thinking level` | `思考等级`: `最低`, `低`, `中`, `高`, `最高`, `关闭` | `极轻`, `轻度`, `标准`, `深度`, `极深`, `思考强度`, `推理等级`, `思考参数`, `关闭思考`, `超高`, `极高` | Reuse the shared `level.*` keys; never add a second level enum. |
| `xhigh` | `最高` | `超高`, `极高`, literal `xhigh` in UI | OpenAI API value only, mapped to `最高`; never a seventh level, never translated, never shown in human copy. Only the admin model-config API value field and CLI `neha model list` keep `xhigh`. |
| `Reasoning` | `推理`, `推理过程`, `推理内容` | `思考过程` | Reasoning output and usage; the live action stays `正在思考…`. |
| `Provider` | `提供商` | — | Model or voice provider. |
| `Model` | `模型` | — | Model entity. |
| `Vault` | `凭证库` | `凭据库` | Credential vault. |
| `Credential` / `Key` / `Token` | `凭证` / `密钥` / `令牌` | `凭据` | Keep the three roles distinct; do not use `密钥` for a generic Credential. |
| `Skill` | `技能` | `流程` | Skill entity and `技能草稿`. |
| `Plugin` | `插件` | — | Plugin entity. |
| `Computer` | `电脑`; `归属`, `本地`, `托管`, `SSH`, `默认` | `主电脑`, `Space 电脑` | Computer entity and its kinds. |
| `Hosted` | `托管` (`托管电脑`, `托管算力`, `托管访问`, `托管用量`) | `云端` | Hosted surfaces; remove `云端` from hosted wording. |
| `Working directory` | `工作目录` | — | Per-Bot working folder. |
| `Background process` | `后台进程` | `后台会话`, `后台槽位`, `进程会话` | Process a Bot runs on a Computer. |
| `Screen` | `屏幕` | — | Computer screen. |
| `Watch` | `观看` | `远程查看` | Watching a Computer's screen. |
| `Take control` | `控制屏幕` | `接管` | Taking control of input; never `接管`. |
| `Credit` | `积分` | `额度`, `部署额度` | Account Credits. |
| `Space quota` | `Space 配额` | `额度` | Control Plane quota; Android's local `Space 数量上限` is a bookmark limit and stays. |
| `Member limit` | `成员月度限额`, `限额` | `额度` | Space Member monthly limit. |
| `Hourly rate` | `小时单价` | `每小时价格`, `每小时费用` | Hosted compute pricing. |
| `Library` | `资料库` | `成果库` | Board Library. |
| `Canvas` | `画布` | — | Board Canvas. |
| `Page` | `页面` | — | Page entity. |
| `File` | `文件` | `附件` | Space File; the email plugin keyword `附件` stays. |
| `Invitation link` | `邀请链接`, `通过链接邀请` | `分享链接` | Invitation product and mode; `分享链接` is for public pages and Bot templates. |
| `Voice input` / `Voice conversation` | `语音输入` / `语音对话` | `听写`, `语音通话` | Voice-to-text and real-time voice; keep the `挂断` button and generic `通话期间`. |
| `Direct access` | `直连访问` | — | Direct connection to a Space. |
| `Relay` | `中继` | — | Self-hosted Relay. |
| `Mute` | `静音` | — | Notification mute. |
| `Authenticator` | `验证器` | — | Authenticator app. |
| `Memory` | `记忆` | — | Bot Memory. |
| `Guideline` | `准则` | — | Bot Guideline. |

### New Chinese copy checklist

1. Before adding or changing user-facing Chinese copy, check the glossary above.
2. Reuse shared enum keys such as `level.*`; never add a second synonymous enum key for a local UI.
3. Prefer corner quotes `「」` in new or touched Chinese UI copy, never curly quotes `“”`, and never use exclamation marks.
4. When a cross-surface term changes, update mail, channels, public pages, Desktop, Android, and `docs/zh-CN/` in the same PR.
5. Before submitting, run `just ui-check` (including `i18n.test.ts` and `font.test.ts`), `just check-specs`, and the affected Rust or shell tests.

## Enforcement

`just check-specs` (`scripts/check_specs.py --strict`) enforces links, anchors, heading structure, lowercase modals, English prose on canonical English guides (`docs/*.md` and `README.en.md`), mirror parity for `docs/zh-CN/`, retired Chinese terminology in `README.md` and `docs/zh-CN/`, and forbidden build-path, schema/protocol-version, internal-table, and transient-phrasing patterns on `README.md`, `README.en.md`, and `docs/`.
