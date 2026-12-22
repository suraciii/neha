# Web search and page reading

PR 1 live-verifiable surface (Space schema 66 / Host schema 18 / protocol 45): built-in `web_search` and `web_fetch`, native server-side search, DeepSeek Search reuse, the Settings fold, Usage counts, and the folded Chat activity.

## Signals

- **Settings → Models → Web search**: a compact fold below the Provider list in the Models workbench, shown in both the Space and My models scopes. `ui/src/pages/settings/ui/ModelWorkbench.tsx` passes the command channel down; `ModelSection.tsx` renders the Space scope and `settings/PersonalModelsSection.tsx` the Personal scope. The collapsed value (`[data-web-search-summary="space"]` or `"personal"`) reads `Automatic`, `Prefer the Model's built-in search`, `Off`, or `Automatic · DeepSeek Search · key saved` / `· no key`; `Loading…` and `Unavailable` are shown for a pending or failed read. Expanding shows the mode radios (`input[name="web_search_mode_space"|"web_search_mode_personal"]`), the provider segmented control (Automatic / DeepSeek Search), the DeepSeek key password field (`input[name="web_search_api_key"]`), **Remove the saved key** when a key exists, **Save**, and a load or save error Banner with **Retry** or the server's sentence. A reader without `can_edit_space` / `can_edit_personal` sees a read-only summary and the note that only a Space Admin can change it (Personal: the Space does not offer Personal search). When the effective choice differs from this scope, the expanded body names what Runs started here actually use.
- **Commands**: `web_search_get` (unit command) returns `WebSearchSettingsView`; `space_web_search_set` and `personal_web_search_set` take `{ config, api_key?, clear_api_key }`. The key never appears in any view or event: only `has_api_key` is derived on every read, and an export never carries it.
- **Chat activity**: a finished `web_search` action row shows its query and the localized source count (e.g. `3 sources`), and a `web_fetch` row shows its URL; each row keeps its success/failure mark and opens its source list under **Sources** (`[data-web-activity]` on native rows, `.activity__sources`). Native Model searches and page reads from `RunReply.web_activities` / `RunStep.web_activities` / `StepView.web_activities` appear as their own `WebRow`s (`data-web-activity="search"|"fetch"`) before that step's actions and never duplicate the client tool rows; the same step's reply and step copies read once. `RunDetailsView` renders them under each step (`run-details__web-list`) and shows a web action's sources inside its expanded body; `TraceStep.web_activities` carries them from `run_trace`.
- **Sources**: every source is `http(s)` and opens in a new tab only when `externalLink()` accepts it (https, or loopback http); a plain public `http` URL stays visible as text, and a `javascript:`, `data:`, `file:`, or credentialed URL never enters the list. The shared sanitizer and label helpers live in `ui/src/shared/lib/tools/webActivity/`; the list component is `ui/src/shared/ui/WebSources/`.
- **Usage**: `UsageCallKind::WebSearch` reads **Web search** in by-call-type breakdowns (`settings.usage.origin.web_search`); `UsageCounts` adds a **Web search requests** row (`[data-counter="web_search_requests"]`) when a Run, Bot, Model, or ledger row reported one, and `hasUsage` treats requests as usage.
- **Routing and approvals** (Rust side): `Automatic` uses a named provider first when one is set (DeepSeek Search; a missing key yields no search rather than falling back to native), otherwise it prefers free native search (DeepSeek direct), then the cheapest paid source (reused DeepSeek key or the Deployment's DeepSeek Provider), then the Model's native paid search; `PreferNative` uses native when supported and otherwise falls back to an available client search; `Off` injects neither tool. A Run with web activity is externally tainted immediately; a tainted `web_fetch` to an ungrounded host asks a one-time approval (no lasting scope) and cross-host redirects stop for re-approval. `web_fetch` refuses loopback/private/cloud metadata addresses, embedded credentials, Vault secrets in the URL or percent-decoded URL, binary files, and PDFs.
- **CLI**: `neha web-search show [--json]` prints `space`, optional `personal` / `deployment`, `effective`, and the edit flags; `neha web-search set-space|set-personal --mode auto|prefer-native|off --provider auto|deepseek [--api-key-stdin | --api-key-file PATH | --clear-api-key]` saves and prints the new view. `NEHA_WEB_SEARCH_KEY` names the key for scripts; a raw `--api-key` flag does not exist.

## Entry points

- UI Settings: `ui/src/pages/settings/ui/settings/WebSearchSection.tsx` (+ `.css`), `SectionProps.ts`, `ModelSection.tsx`, `PersonalModelsSection.tsx`, `ModelWorkbench.tsx`, `SettingsDialog.tsx`, `SettingsPage.tsx`.
- Chat fold: `ui/src/pages/chat/model/actionIntent.ts`, `runActivity.ts`, `recordFold.ts`, `runRuntime.ts`, `ui/src/pages/chat/ui/ActivityCard.tsx` (+ `.css`), `RunDetailsView.tsx` (+ `.css`), `ui/src/shared/lib/tools/webActivity/`, `ui/src/shared/ui/WebSources/`.
- Usage: `ui/src/entities/usage/ui/UsageCounts/UsageCounts.tsx`, `ui/src/shared/lib/usage/usage.ts`, `ui/src/pages/settings/ui/settings/{UsageSection,SpaceUsageSection}.tsx`.
- Wire types: `crates/neha/src/{surface,model,usage,record}.rs`, `crates/neha-wire/src/main.rs`, generated `ui/src/generated/{surface,record,usage,state,commands}.ts`, `ui/src/shared/api/wire/wire.ts`, `ui/src/shared/api/ws/ws.ts`.
- Runtime and routing: `crates/neha-space/src/model/web_search.rs`, `crates/neha-space/src/commands/{web_search.rs,runs/runtime/web.rs,runs/read.rs}`, `crates/neha-bot/src/run/journal/recorder.rs`, `crates/neha-bot/src/run/auto_review/mod.rs`, `crates/neha-model-client/src/{openai_chat,openai_responses,anthropic,web/*}.rs`, `crates/neha-net/src/net.rs`.
- CLI: `crates/neha-app/src/cli/web_search.rs`.

## Verify-neha recipe

1. Launch an isolated state with the mock Model and register the Owner:

   ```bash
   STATE=/tmp/neha-verify-web-search.json
   node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
   node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"
   ```

2. Check the wire surface through the real CLI: `web-search show --json` reports default `auto`/`auto` for `space` and `effective`, `can_edit_space: true`, and no key; `set-space --mode off` persists and prints `mode=off`; `set-space --mode auto --provider deepseek --api-key-stdin` (pipe a synthetic key) shows `api key=saved` without the value; `set-space --clear-api-key` clears it. `web-search set-personal` is refused on a Space that does not allow Personal Providers.
3. In the browser (`--browser`), open **Settings → Models**, scroll to **Web search**: the collapsed line states the saved choice; expand it, switch modes and the provider, save with a synthetic key, and confirm the line updates and the key is never echoed. Reopen to confirm the saved mode persists. As a non-Admin Member, the fold opens read-only and names the Space Admin.
4. Folded activity: the bundled mock Model always answers `write_file` when tools are offered, so a stock `--with-mock-model` launch does not exercise web tools. The folded `web_search` / `web_fetch` rows, the `Sources` fold, HTML link safety, and the native `web_activities` rows are verified deterministically by the vitest suite below (recorded action outputs and `TraceStep.web_activities` fixtures). With a real Provider and outbound network, set `mode` to `auto` with no search source (or `prefer-native` on a Model without native search) so only `web_fetch` is offered, ask a Bot to read a public `https://` page, and confirm the `Web fetch` row, its URL, and its folded page link in the activity card and **View process**; a Model with native search shows its own `data-web-activity="search"` rows under the step without a duplicate client row.
5. Usage: after a real `web_search` call (a configured search source, or a native-search Model) open **Settings → Usage** and the Run details; confirm the **Web search** call type and the **Web search requests** count. Without network or a search source, the vitest Usage cases cover the label and count deterministically.
6. Taint and approval: the one-time `web_fetch` card (shares-data caution, no lasting Allow), refusal of `https://127.0.0.1/` and Vault-secret-bearing URLs before any network access, and the cross-host redirect stop are covered by the `neha-space` / `neha-bot` Rust tests below; live confirmation needs a real Model Run that first searches and then reads a new host.

Focused deterministic checks that stand in for external network calls:

```bash
pnpm --dir ui exec vitest run src/pages/settings/ui/settings/WebSearchSection.test.tsx src/pages/chat/ui/ActivityCard.test.tsx src/pages/chat/ui/RunDetailsView.test.tsx src/shared/lib/tools/webActivity/webActivity.test.ts src/shared/lib/usage/usage.test.ts src/pages/settings/ui/settings/UsageSection.test.tsx
cargo test --locked -p neha-space --all-features --lib -- web_search
cargo test --locked -p neha-net --all-features --lib -- web_fetch
cargo test --locked -p neha-bot --all-features --lib -- web_fetch
```

`just codegen` must stay green so `StoredWebSearchConfig`, `UserWebSearchSet`, `WebActivityRecord`, `TraceStep.web_activities`, and the three commands stay in the generated client types.

## Gotchas

- A DeepSeek Search key is stored sealed in `space_secrets` (`web-search:space` / `web-search:personal:{user}`); it is never returned, logged, or recorded. An export of the Space contains the config but not the key, and `has_api_key` is recomputed on read.
- Personal search configuration and keys are used only in the owner's own container; a shared Group or shared Board resolves to Space (or Deployment) only. The Settings fold therefore shows the Space scope in every Space and the Personal scope only when the Space allows Personal Providers.
- `web_fetch` cannot reach loopback even on a Local Space that allows private endpoints, so a local test HTTP server cannot stand in for a public page; verify network paths with the Rust tests or a public URL, and verify rendering with the recorded fixtures.
- The DeepSeek provider key reuse needs a DeepSeek Provider in the same scope; a custom OpenAI-compatible endpoint does not get server-side search, and a bare relay that names a Model it cannot search leaves only `web_fetch`.
- Built-in search in PR 1 covers DeepSeek, OpenAI Responses, Anthropic Messages, Alibaba Cloud Qwen, and Zhipu GLM only. Moonshot Kimi's standalone endpoint is not enabled in this release and Kimi is treated as having no built-in search; Deployment-level standalone search configuration and billing are also left to the next release (an enabled Deployment DeepSeek Provider can still be reused under Automatic).
- `just codegen` lists `StoredWebSearchConfig` and `UserWebSearchSet` explicitly in `crates/neha-wire/src/main.rs`: its `export!` list calls `TS::export`, which does not export dependencies. A type added only as a field dependency will be missing from `ui/src/generated` until it is listed.
- Do not edit `specs/` for this feature without human confirmation; user-visible guidance lives in `docs/web-search.md`, `docs/tools.md`, and `docs/usage.md`.
