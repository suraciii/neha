# Onboarding and Chat

## Sub-features

- `setup-owner`: First-run Owner registration through the one-time `#token` setup URL printed by `neha serve`; Neha Desktop's **Start on this computer** completes the same Owner setup automatically with the OS username and no password form, and the `/setup` URL stays the manual fallback. Completing it creates the default Space and Neha, the Owner's built-in Primary Bot, and lands in Neha's Chat.
- `provider-connect`: Connecting a catalog or custom OpenAI-compatible Provider from the in-Chat `ChatModelOnboarding` prompt (`ui/src/pages/chat/ui/chat/ChatModelOnboarding.tsx`) or Settings → Models, diagnosing a missing `/v1` suffix, and selecting Models. No separate full-screen SetupPage exists: a Space without a usable Model opens Neha's Chat, where an Admin connects a Space Provider and a Member who may use Personal Providers chooses **Connect my personal Provider**. The personal-Model policy closes live: when an Admin turns **Allow Personal Providers** off, an open Chat on a Personal Model turns `model_unavailable` without a reload and the prompt says "Personal models are turned off in this Space. Switch to a Space model to continue." with **Switch model** (`[data-onboarding-switch-model]`), and `BotModelPicker` hides Personal Models (`ui/src/pages/chat/model/recordFold.ts` folds `neha.space.updated`).
- `built-in-primary-bot`: Every Member gets exactly one built-in Primary Bot (initial name `Neha`) when they join, on the Member's own Default Computer, regardless of Providers, Models, or the default Model. It cannot be deleted (`Primary Bot cannot be deleted`), switched (`neha bot primary set` is refused; `neha bot primary` stays a read-only query), or shared one-to-one (`Primary Bot cannot be shared`); it still joins Groups and Boards, and its owner customizes it fully. A historical 0-Bot Member is restored idempotently on the next handshake.
- `first-bot-chat`: Sending a Chat Message from Neha's Chat, executing a tool call (`write_file`), and opening the Run process beside the reply. The only legitimate 0-Bot state is a non-Owner Member of a Local Space without a Hosted sandbox who has not paired a computer: the main area shows the pairing card **Pair your computer to start talking to Neha** with **Add a computer** (opens Settings → Computers), never `"Select a Chat to open it."`; `computer_add` then creates Neha automatically.
- `bot-overview`: The Chat title toggles Activity and Library. The gear opens Bot settings separately.
- `desktop-file-actions`: File cards, row-style File rows, the image viewer, the audio player, the PDF preview, and Bot Library File rows offer **Open** and **Save as…** in the desktop app; an executable or script is revealed in the file manager instead of run, and a browser keeps its download link.
- `multimodal-message`: The composer accepts up to 10 Files at once (multi-select, multi-drag, or pasted images) as a thumbnail/chip strip. The sent Message groups consecutive images into one grid and opens them in one viewer with arrow-key navigation, plays audio inline with a progress bar and `1.0x`/`1.25x`/`1.5x` speeds, opens a PDF in a sandboxed preview dialog, and keeps every other File as its download card. **Copy message** writes rich text plus clean plain text, and its menu keeps **Copy Markdown**.
- `folder-reference`: Dragging a folder into the message box inserts its path in the desktop app for a Bot on this computer, and shows one hint line otherwise.
- `background-processes`: The Chat header pill and **Activity → Computer** list background processes, with a tool badge for `dsh`/`pi`/`codex`/`claude`, copyable working directory, session identifier, and output, a live read-only terminal preview, a wide terminal dialog, and a two-step Stop on every surface.
- `chat-persistence`: Restarting `neha serve` and confirming Chat history and workspace files survive.
- `chat-suggestions`: An empty Bot Chat shows three starting suggestions immediately (static copy), then the server's `chat_suggestions` command may replace them in place with three validated Model suggestions grounded in the Bot's name, description, working instructions, recent Boards, and owner Guidelines. The answer is cached per Account and redacted context fingerprint, concurrent opens share one upstream call, and an off-spec reply cools that context for 30 seconds before another Model call.

## How to get to it (user POV)

- First launch prints `Setup: http://127.0.0.1:<port>/setup#<token>` and `Open in a browser: http://127.0.0.1:<port>` (or `Local browser:` in dual-origin mode).
- Submitting `input[name="identifier"]` and `input[name="password"]` creates the Owner, the default Space, and Neha, and lands directly in Neha's Chat; no full-screen setup page follows. With no usable Model, the Chat shows the in-Chat onboarding prompt (`[data-chat-onboarding]`): for an Admin, **Hi, I'm Neha. I don't have a model yet. Pick a provider to get started.** with the Provider form (**Custom endpoint** opens `input[name="base_url"]`, `input[name="api_key"]`, **Test connection**, and **Fetch available models**). The prompt clears in place and `textarea[name="message"]` unlocks when a usable Model exists.
- Neha's Chat carries `textarea[name="message"]` and `button[aria-label="Send Message"]`. Once a usable Model exists (a Space default Model, or your own usable Personal Model when the Space allows Personal Providers), the roster's **New** -> **New Bot** (`input[name="bot_name"]` -> **Create Bot**) creates an additional Bot and opens its Chat; when the Space has no default Model, the form picks your usable Personal Model for the new Bot. The form asks only for the Bot's name and Computer; the Bot's folder inside that Computer's working directory is named from the Bot when it is created, then locked, and appears read-only in Bot settings (folded details). In the desktop app, when the Bot's folder is on this machine's paired Local Computer, that folder row has **Open folder** and opens in the file manager; a browser, another Computer, or a Hosted or SSH Computer has no such button. A failed open leaves **The folder could not be opened. Open it from your file manager instead.** on the row.
- Open the roster menu of Neha and of another Bot you own: Neha's menu has no **Delete Bot**, the other Bot's menu has no **Set as Primary Bot**, and Neha's settings have no **Who can use it**. From the CLI, `neha bot primary` prints Neha; `neha bot primary set <bot>` is refused with `the Primary Bot is built in and cannot be changed`; `neha bot delete` on Neha answers `Primary Bot cannot be deleted` and `neha bot share` on Neha with Named Users or Everyone answers `Primary Bot cannot be shared`. A Member invited to a Local Space without a Hosted sandbox who has not paired a computer lands on the pairing card, and pairing creates Neha.
- At 1440px in a fresh browser, confirm the overview starts closed. Leave a draft in Chat, select the Bot's name, choose **Library**, open **Bot settings**, edit **Working instructions**, blur, then **Undo**. Back must restore the selected Library and the draft. Resize the two vertical separators; reload to check their widths, then double-click each to reset. Drag the roster divider below 210 pointer pixels to fold it to 88px, use an avatar, and expand it again; drag the overview below 244 and release to close it, or drag back first to cancel. Close the overview and reload to verify it stays closed. At 1024px, opening the overview must cover only Chat while the roster stays usable; choosing another Bot closes the drawer in one click. At 390px, open the overview from the Bot's name: Back is at the top left and the settings gear at the top right; Back from settings must return through the overview to the Chat.
- With Neha as the management-enabled Primary Bot and a Provider that calls `space_create_bot`, check that the reply links to the newly created Bot from the reply actions. Follow **Open Chat**, choose an example without sending it, and preview the Primary Bot without leaving the draft.
- With a background process running (for example a Bot that called `process_start` with `background: true`), the Chat header shows **1 background process**. Open it to check the tool badge, working directory copy, session copy or resume command copy, and the inline terminal that refreshes while the process runs. Expand it (`.process-dialog-open`) to check the wide read-only dialog closes the Popover, keeps its final frame after a two-step Stop, and shows **Output is no longer kept for this process.** when the Computer drops the ended session; closing the dialog returns focus to `.chat__processes`. At 390px confirm the toolbar does not overflow.
- With a File delivered in a Chat, check the File card, a row-style File row (for example in a Board's Library), the image preview and its viewer, and the Bot Library's File rows. In the desktop app each offers **Open** and **Save as…** and no `a[download]`; in a browser the `a[download]` download link stays and no Open/Save actions appear. **Open** opens a regular File with the system application; **Save as…** opens the native save dialog and dismissing it adds no message. Open an executable or script File (such as `tool.sh`): it is shown in the file manager instead of run, and the card says **Showed the file in the file manager**.
- Drag a folder into the message box. In the desktop app with a Bot on this computer (or a Bot member in a Group on this computer), the folder's path is inserted at the caret as plain text and no attachment appears. Otherwise, including in a browser, for a Bot on another computer, or when the path cannot be resolved, no attachment appears and the composer shows **To reference a folder, drag it into the Neha desktop app or paste its path.** Dragging regular files still attaches them as Files, up to 10 at once.
- Open an empty Bot Chat whose Bot has a Model. Three suggestion buttons appear at once; when the Model answers, their labels change in place without clearing the draft or the composer. Click one without sending: it fills the message box and keeps the draft editable. Reopen the same empty Chat: the same three suggestions return from the fingerprint cache (no second Model call). Edit the Bot's description or working instructions and reopen: the context changes and a new Model call runs.
- CLI entry points: `neha bot primary` (read-only), `neha bot create <name>`, `neha chat list`, `neha chat send --bot <name> "<text>" --follow`.

## Driving it with control-neha

```bash
STATE=/tmp/neha-verify-state.json
EVIDENCE=/tmp/neha-verify-onboarding

# Launch with local mock OpenAI server (no external API keys or network)
node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model

# HTTP + UI bundle + Owner session + restart/restore baseline proof
node .agents/skills/verify-neha/control-neha.mjs smoke --state "$STATE" --evidence-dir "$EVIDENCE" --server-only

# Full Playwright browser walkthrough: Owner setup lands in Neha's Chat, in-Chat /v1 probe, tool call, reply menu, restart, restore
just smoke-browser

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Observed success: `proof.json` reports `checks.ownerSession.status === 200`, `checks.bundledUi.status === 200`, and `checks.mockModel.models` contains `smoke-model`. For browser runs, `control-neha.mjs smoke --browser` captures an HTTP-OK entry-page screenshot (`browser-entry.png`) with zero page errors. `just smoke-browser` (`scripts/e2e/smoke.mjs`) exercises the full walkthrough without leaving the Space for a setup page: after Owner registration it lands in Neha's Chat and connects the mock Provider from the in-Chat prompt, hover reveals **Copy message**, the phone's **Message actions** menu opens **View process**, and `smoke.txt` survives a restart and restore on disk.

For the desktop File and folder-reference checks, run the focused UI and desktop tests:

```bash
pnpm --dir ui exec vitest run src/shared/ui/FileCard/FileCard.test.tsx src/pages/chat/ui/BotLibrary.test.tsx src/pages/chat/ui/chat/useComposer.test.tsx src/pages/chat/ui/botPanel/ComputerTab.test.tsx
node --test apps/desktop/test/workspace-bridge.test.js
```

For the empty-Chat suggestions path, inspect `chat_suggestions` in the browser network/WS frames or run the focused command tests:

```bash
cargo test -p neha-space --all-features --lib -- commands::suggestions:: commands::tests::suggestions::
```

Server entry points: `crates/neha-space/src/commands/suggestions.rs` (`chat_suggestions`, `SuggestionCache`), `crates/neha-space/src/commands/tests/suggestions.rs`, `crates/neha-space/src/commands/bots.rs` (`ensure_primary_bot`, and the `bot_delete`, `bot_sharing`, and `user_primary_bot_set` guards), and the client effect in `ui/src/pages/chat/ui/chat/MessageTimeline.tsx` (stable string key; dynamic replacement keeps suggestion focus).

## Gotchas

- `neha serve --port 0` binds a fresh ephemeral port on every restart; reuse the path/search/hash on the new `origin` rather than the pre-restart port.
- `canCreateBot` (`ui/src/app/App.tsx`, mirrored in `ui/src/app/model/route.ts`) is Personal-Model aware: **New Bot** is offered when the Space has a default Model, or when `allow_personal_providers` is on and you have a usable Personal Model. A Space with neither hides **New Bot**, but Neha exists regardless and opens with the in-Chat prompt.
- Browser assertions require `pnpm --dir scripts/e2e install --frozen-lockfile`; if Playwright is absent, `control-neha.mjs smoke --browser` exits non-zero rather than silently falling back.
