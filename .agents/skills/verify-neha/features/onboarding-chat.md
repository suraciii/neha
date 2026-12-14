# Onboarding and Chat

## Sub-features

- `setup-owner`: First-run Owner registration through the one-time `#token` setup URL printed by `neha serve`.
- `provider-connect`: Connecting a catalog or custom OpenAI-compatible Provider, diagnosing a missing `/v1` suffix, and selecting Models.
- `first-bot-chat`: Creating the first Bot, sending a Chat Message, executing a tool call (`write_file`), and opening the Run summary beside the reply.
- `bot-overview`: The Chat title toggles Activity and Library. The gear opens Bot settings separately.
- `chat-persistence`: Restarting `neha serve` and confirming Chat history and workspace files survive.

## How to get to it (user POV)

- First launch prints `Setup: http://127.0.0.1:<port>/setup#<token>` and `Open in a browser: http://127.0.0.1:<port>` (or `Local browser:` in dual-origin mode).
- Submitting `input[name="identifier"]` and `input[name="password"]` lands in the Provider connection flow (**Custom endpoint** opens `input[name="base_url"]`, `input[name="api_key"]`, **Test connection**, and **Fetch available models**).
- Once a Provider and default Model exist, the roster's **New** -> **New Bot** (`input[name="bot_name"]` -> **Create Bot**) opens the Bot's Chat with `textarea[name="message"]` and `button[aria-label="Send Message"]`.
- At 1440px in a fresh browser, confirm the overview starts closed. Leave a draft in Chat, select the Bot's name, choose **Library**, open **Bot settings**, edit **Working instructions**, blur, then **Undo**. Back must restore the selected Library and the draft. Resize the two vertical separators; reload to check their widths, then double-click each to reset. Close the overview and reload to verify it stays closed. At 390px, open the overview from the Bot's name; Back from settings must return through the overview to the Chat.
- With a management-enabled Bot and a Provider that calls `space_create_bot`, check that the reply links to the newly created Bot even with Run details off. Follow **Open Chat**, choose an example without sending it, and preview the Primary Bot without leaving the draft.
- CLI entry points: `neha bot create <name>`, `neha chat list`, `neha chat send --bot <name> "<text>" --follow`.

## Driving it with control-neha

```bash
STATE=/tmp/neha-verify-state.json
EVIDENCE=/tmp/neha-verify-onboarding

# Launch with local mock OpenAI server (no external API keys or network)
node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model

# HTTP + UI bundle + Owner session + restart/restore baseline proof
node .agents/skills/verify-neha/control-neha.mjs smoke --state "$STATE" --evidence-dir "$EVIDENCE" --server-only

# Full Playwright browser onboarding + /v1 probe + tool call + reply menu + restart + restore
just smoke-browser

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Observed success: `proof.json` reports `checks.ownerSession.status === 200`, `checks.bundledUi.status === 200`, and `checks.mockModel.models` contains `smoke-model`. For browser runs, `control-neha.mjs smoke --browser` captures an HTTP-OK entry-page screenshot (`browser-entry.png`) with zero page errors. `just smoke-browser` (`scripts/e2e/smoke.mjs`) exercises the full walkthrough: hover reveals **Copy message**, the phone's **Message actions** menu opens **Run details**, and `smoke.txt` survives a restart and restore on disk.

## Gotchas

- `neha serve --port 0` binds a fresh ephemeral port on every restart; reuse the path/search/hash on the new `origin` rather than the pre-restart port.
- A Space with no Provider or no default Model hides Bot creation (`canCreateBot` in `ui/src/app/model/route.ts`).
- Browser assertions require `pnpm --dir scripts/e2e install --frozen-lockfile`; if Playwright is absent, `control-neha.mjs smoke --browser` exits non-zero rather than silently falling back.
