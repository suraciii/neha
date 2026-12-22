# Computer Use: Screen, Browser, Local Apps, and Computer MCP

## Sub-features

- `hosted-screen`: watching a worker-backed Hosted Computer's Screen in Chat, the action line and click ring, the Screen workbench (`Screen` / `Processes` / `Chat files`), and **Take control** / **I'm done** (noVNC wire path plus the control lease and pause/resume record).
- `hosted-browser`: the loopback-only semantic browser in the same Worker (`browser_navigate`, `browser_snapshot`, `browser_act`), screenshot frame deduplication and the unchanged-picture loop warning on `screen_act`.
- `local-screen-apps`: Local Computer watching/control, plus experimental (`local_app_control`, off by default under **Settings → Preferences → Experimental features** or `neha feature enable local_app_control`) `app_observe` / `app_act` / `app_windows` and the pinned DSH Computer Use helper with `agent-desktop` fallback, driver/permission reporting and the permission guide.
- `computer-mcp`: owner-configured `<computer_home>/mcp.json` servers exposed as `computer:<server>` groups in the owner's solo containers, the editable Settings list (**Computer MCP servers**: absent from the first-screen DOM while empty and error-free, mounted only when the owner expands the **Advanced** fold at the page bottom; on the first screen once a server exists or the configuration was refused; **Add server** / **Edit** / **Remove** with a hot reload), and Computer MCP approval/taint behavior.

## How to get to it (user POV)

- **Hosted Screen**: create a Bot on a `hosted` Computer in a worker-backed Space, run something that takes a screenshot, then open the Bot's Chat. Its Screen panel shows the live desktop. While watching, the panel names the current screen action and marks a pointer action for up to 600 ms; the **Screen / Processes / Chat files** workbench appears when Processes or Chat files have content. Choose **Take control**, click/type/scroll in the panel (or use the phone's Direct touch/Trackpad bar), then **I'm done**. A Bot's Control request Card opens the Screen or lets it continue.
- **Semantic browser**: on the same worker-backed Hosted Computer, the Bot can call `browser_navigate`, `browser_snapshot` (optionally with `query`), and `browser_act`. The visible browser is the one you can watch and take over; tabs opened by the Bot are in the same browser. A Vault `fill_secret` is allowed only on the HTTPS origin captured by the latest snapshot; it is typed inside the Worker without entering the record, logs, or Model context.
- **Pixel loop**: after `screen_act`, a screenshot with the same pixels as the previous one comes back as text telling the Bot to use that state or switch strategy, not as another JPEG. Three successful `screen_act` batches whose trailing pictures remain unchanged since the last new screen picture add a warning; `screen_act` batches stay within the 24-step limit. `screen_act` scroll supports `left` and `right` as well as vertical directions.
- **Local apps**: install/start the Local Computer daemon (`neha computer run`, or let the desktop app start this machine). The Computer greeting reports `app_control_driver` (`dsh-cua`, `agent-desktop`, or `none`). On macOS/Windows x64 the daemon prefers the pinned DSH Computer Use helper; if it is missing/damaged/denied and `agent-desktop` is installed, it falls back and reports the active driver. Use **Request permission** / **Open settings** on a denied DSH permission and reconnect after granting access. `app_observe` returns an accessibility tree (with optional `query`, `show_diff`, `screenshot: true` for a single-window image); `app_act` batches click, key, type, scroll, drag, paste, `type_secret`, set-value, show, activate, and waits within the step limit.
- **Computer MCP**: in Settings → Personal Computers open a Computer you own. With no servers and no configuration error the **Computer MCP servers** section is not on the first screen: it mounts only when the owner expands the **Advanced** fold at the bottom of the page; once a server is configured or the configuration was refused, it shows on the first screen (name, state, tool count), and **Edit configuration** replaces **Add server** while refused. The list is *unknown* (not empty) while the Computer is offline, its daemon is older than channel 23, the viewer is not the owner, or the Hosted Computer is process-local rather than worker-backed; a connected owner's Computer with no servers shows an empty list. The owner of a Local or worker-backed Hosted Computer gets **Add server**, **Edit**, and **Remove** (**Remove {name}?**); SSH shows no section, and a process-local Hosted Computer or a non-owner sees the list without actions. **Add server** / **Edit** open a form (**Server name**, **Command**, **Arguments** one per line, **Environment variables** stored on the Computer only, never in the Space Vault): opening it reads the full table with `computer_mcp_config_get`, saving replaces it with `computer_mcp_config_set` while keeping untouched `cwd`/timeout fields, and **Saved. Changes apply right away.** means the daemon hot-reloaded and the tool inventory updated without a restart (optimistic locally, then refreshed by the inventory event). A refusal shows "The Computer's MCP configuration was refused: {reason}" with file names, paths, and `chmod` hints replaced by "the MCP configuration" (`mcpConfigErrorText`). A daemon on channel 23–26 still lists its servers, but **Add server** / **Edit** answers with the upgrade message from the configuration read. The Bot's **Tools & credentials** tab lists them as **Local tools from {computer}** with **Open {computer} settings**. `neha computer mcp add/remove` still edits the file locally. The Bot loads `computer:<server>` groups on demand through `load_tools` and sees tools as `mcp__computer_<server>__<tool>`.
- **Approvals and taint**: reading this Computer's own shell, files, screen, or Home Computer MCP answers does not by itself make a later Local command/write/desktop action ask. External reads do: external web/browser reads, Space MCP or other external MCP answers, Library Pages, another Computer, Watcher/ProcessEvent wakes, and Subagent deliveries/details that read them. A Local mutation after external taint follows the machine's execution policy whatever the Run read: Standard and Minimal prompts add no card, and under Auto review a review Model checks the change and asks only when unsure (the card keeps the reviewer's sentence); Space MCP writes, memory, automation/Standing Work and Subagent inheritance keep the aggregate taint. A Computer MCP call to the Home Computer uses the machine's own policy and rules: an explicit `Ask` rule asks every time, a lasting Allow rule covers the call even in a tainted Run, and Auto review reviews only a change no lasting answer covers (`specs/bot/approvals.md` is authoritative). Under Auto review, the review request can include a bounded **outside-only targets** list extracted from external Action outputs that the action names and your own request does not; the external text itself is never sent.

## Driving it with control-neha

Local (no Docker) — real binary, UI, mock Model and a disposable home:

```bash
STATE=/tmp/neha-verify-computer.json
EVIDENCE=/tmp/neha-verify-computer-evidence

node .agents/skills/verify-neha/control-neha.mjs doctor
node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"

# Real CLI surfaces shipped by the Computer Use PRs
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- computer mcp list
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- computer update --help
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- computer run --help

# Server-only smoke; browser smoke additionally needs `pnpm --dir scripts/e2e install`
node scripts/e2e/smoke.mjs --server-only --state "$STATE" --evidence-dir "$EVIDENCE"
node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Worker-backed Hosted Computer (Docker required; noVNC needs a browser):

```bash
STATE=/tmp/neha-verify-hosted.json
node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model --hosted single --port 38901
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE" --username owner@example.test
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- computer create --name Screenshot
# Use the real UI to create a Bot on that Computer, watch its Screen and take control;
# then repeat the Screen panel check with a Bot screenshot and a browser_snapshot action.
```

Watch the whole screen with the release gate's real browser smoke (not a substitution for the manual Screen checks):

```bash
just smoke-browser
```

Computer MCP against a temporary daemon home (no Space needed):

```bash
export NEHA_COMPUTER_HOME="$(mktemp -d /tmp/neha-mcp-XXXXXX)"
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- computer mcp add echo \
  --command /bin/sh --args -c --args 'exec cat >/dev/null'
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- computer mcp list
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- computer mcp test echo
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- computer mcp remove echo
```

The echo command above is a placeholder that completes the stdio framing; replace it with a real MCP server (for example `npx -y @modelcontextprotocol/server-everything`) to exercise tools. The real CLI integration tests use a deterministic fake stdio server.

## Automated checks that sit behind this page

Run these before claiming the feature is healthy; they are deterministic and do not need physical machines:

```bash
cargo nextest run --locked --all-features -p neha-space server::screen_local
cargo nextest run --locked --all-features -p neha-space server::vault
cargo nextest run --locked --all-features -p neha-computer local::mcp
cargo nextest run --locked --all-features -p neha-computer browser
cargo nextest run --locked --all-features -p neha-space auto_review
cargo nextest run --locked --all-features -p neha-record state::tests::runs
pnpm --dir ui exec vitest run src/app/App.computers.test.tsx
```

`scripts/e2e/smoke.mjs --server-only` covers the Local deployment smoke path; `--browser` exercises the real browser UI (including Chat and Settings) and must not be silently replaced by `--server-only` when Playwright is unavailable — report that explicitly.

`scripts/e2e/smoke-screen.mjs` is the focused offline Computer Use smoke: it checks a loopback fixture page, real `neha serve` Owner setup and `/api/host/config`, and `neha computer mcp add|list|test` against a generated stdio echo server. It does not start a Hosted worker, so it always records the Hosted screen/noVNC/browser path as `SKIPPED` with the prerequisite; `--require-hosted` turns that record into a failure when a Hosted harness is expected. Create the evidence directory before asking for a proof file:

```bash
mkdir -p /tmp/neha-screen-smoke
NEHA_SMOKE_BINARY=target/release-fast/neha NEHA_SMOKE_UI=ui/dist \
  node scripts/e2e/smoke-screen.mjs --evidence /tmp/neha-screen-smoke
```

## Gotchas and limits

- **Physical-machine acceptance is pending** for the macOS/Windows DSH Computer Use helper (`app_control_driver = dsh-cua`): TCC/permission guidance, key chords, single-window screenshots, background focus (`USER_ACTIVE`), self-process exclusion, held-input release on exit, and the Windows named-pipe helper lifecycle must be checked on macOS 14+ and Windows 11 x64 physical machines. `agent-desktop` fallback on Windows arm64 and older macOS, Wayland capture/control, and Windows/macOS local Screen input are also unverified. Do not present automated Linux results as physical-machine proof.
- A process-local Hosted Computer (Local Space without a Worker Supervisor) has **no Screen, no browser, and no Computer MCP channel**; use a worker-backed Hosted Computer. A process-local Hosted Computer is still first-class for shell/file tools.
- Screenshot deduplication compares pixel hashes of the previous picture; a changed picture resets the loop warning. A screenshot may be stale only if the Run has not observed after a change — re-observe before acting.
- The semantic browser acts on the live browser shared with the noVNC Screen. Taking control while the Bot is acting pauses the Bot before its next Computer Action; the Bot re-observes after you give control back. If you navigate away, the latest snapshot's refs and HTTPS origin check protect Vault fills, not your other clicks.
- `browser_act` `fill_secret` requires a later snapshot's HTTPS origin; it does not bind a saved Vault entry to a particular site. The Bot chooses the entry and target field, as with `screen_act` and `app_act` secret fills.
- Computer MCP `mcp.json` is owner-only (`0600`), no symlinks, no unknown fields, at most 32 servers, 256 KiB. `env` values are local configuration, never Space Vault credentials; the configuration lives only on the machine — the Space keeps no copy and hands out no Vault secret, and the owner's edits from Settings (`computer_mcp_config_get` reads the full table, `computer_mcp_config_set` saves it whole) or `neha computer mcp` only ask the daemon to write, which stays the single writer (owner check, atomic write, `0600`). Servers run natively on a Local Computer (the owner's trust boundary) and inside the worker container on a worker-backed Hosted Computer; retiring Space-side `stdio` MCP does not touch them, since Computer MCP servers stay local child processes speaking stdio to the daemon.
- Computer MCP tools are available only to the Computer's owner, on a non-SSH Computer, in the owner's solo containers (1:1 Chat, single-owner Group, or solo Board, including a solo Board Task), on an owner-watched Run and never for a Subagent, while the daemon is online and at channel version ≥23. Explicit Ask rules and the first-use and execution policy still apply; version 23 daemons do not receive MCP frames if the Space is older. Editing from Settings needs channel version ≥27 (23–26 list their servers; **Add server** / **Edit** then answers with the upgrade message), and a process-local Hosted Computer has no channel and so no Computer MCP.
- Outside-only targets are an auxiliary review signal, not semantic proof: extraction is deterministic and bounded (depth ≤6, ≤10 targets, 120 characters each, newest 200k characters of finished external Action outputs), folds case/whitespace, and does not apply NFKC normalization or public-suffix expansion. Variants and older targets may be missed; only the extracted strings, never the external source text, reach the review Model.
- The existing `settings-models-computers.md` page owns the general Computer pairing/permissions UI; this page owns the Screen/browser/app-control/Computer MCP runtime surfaces. Read both when a change spans the Settings list and a live daemon channel.
