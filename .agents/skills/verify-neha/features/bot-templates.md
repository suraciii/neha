# Bot templates

Live-verifiable surface for `.neha-bot` Bot templates: sharing a curated draft, Hosted public Bot template links, URL import, Primary Bot link cards, and starter prompts.

## Sub-features

- `bot-template-draft`: On an ordinary Bot's settings, its owner sees **Share → Send a copy** (with **Ask <Bot> to prepare one** when no copy is ready); the Primary Bot has no template-sharing entry. Choosing it opens the owner's 1:1 Chat with that Bot and sends the draft request; the Bot posts a draft template Card (`[data-bot-template-card="draft"]`). The draft Card's **Share a copy** (or **Review copy** with soft warnings) action opens the review drawer with the whole template, editable name and description, per-Guideline/Skill/Plugin checkboxes, script warnings, and the security scan. A HardBlock keeps raw fields out of the DOM, blocks save/publish, and names only the field paths; SoftWarnings require the confirmation checkbox for the current contents. **Save copy file** saves the re-validated canonical file. A newer draft turns the older Card **Replaced**; a busy Chat or open draft refuses to overwrite.
- `bot-template-public-link`: A Hosted Space with `NEHA_PUBLIC_PAGES_ORIGIN` (or `[public_pages].origin`) and public links allowed shows **Publish** or **Update link** in the draft review drawer (**Share a copy** / **Review copy**, also reachable from **Share → Send a copy**); a Local Space never shows Publish, a link, or QR and keeps **Save copy file** only. Publishing stores `public-templates/<sha256(token)>.json` (≤ 2 MiB) and shows the link, **Copy link**, and QR. The active Card shows **Published**; a newer draft shows **Update link**, which keeps the same URL and atomically replaces the stored snapshot. Bot settings' **Public template link** section shows the link, copy, QR, **Published** time, **Update template**, and two-step **Revoke link**; after revocation the Card and section show **Revoked** persistently, the URL answers 404 at once, and publishing again mints a new link. Deleting the Bot removes the link, blob, sealed token, and `bot_template_links` row. Public routes are `/t/<token>` (Standalone SingleOrigin) or `/t/<space_id>/<token>` (multi-Space Subdomain and Cluster), with `/download` (or `Accept: application/vnd.neha.bot-template+json`) returning the `.neha-bot` bytes with an attachment name; the HTML preview is cookie-less, DB-free, strictly escaped, capped by a strict CSP, `noindex`/`nofollow`/`noarchive`, `no-referrer`, `nosniff`, and has no `Set-Cookie`. It shows **Copy import link**, **Download .neha-bot**, the `neha bot import <link>` command, starter prompts, and a folded **What's inside** with Skill scripts, but no source Space name, domain, accounts, other Bots, memory, chats, Files, or Pages.
- `bot-template-url-import`: `bot_template_preview` and `bot_template_import` take exactly one of `file` or `url`. URL mode fetches through the `neha-net` outbound policy: `https` only (loopback `http` only when `NEHA_ALLOW_PRIVATE_ENDPOINTS=true`), at most 3 re-checked redirects, 15-second timeout, and a 2 MiB streamed cap. 404/410 answers `This template link is no longer available.`; every other fetch failure answers `This link cannot be fetched from this Space. Open it in a browser, download the .neha-bot file, and upload it here instead.` A hard-blocked URL preview sets `hard_blocked` and stores nothing. The New Bot subpage (`ui/src/app/shell/NewBotTemplateForm.tsx`) shares `BotTemplateImportReview.tsx` with Chat. Test a masked hard block (no create, **Replace template** available), a warning requiring confirmation, and a valid template with recommended Plugins. Skill scripts are listed, not run.
- `bot-template-primary-hook`: In a Hosted Space, a 1:1 text message to the Primary Bot carrying a `/t/<token>` or `/t/<space_id>/<token>` link on this deployment's configured public origin creates an Import template Card and queues no model Run; **Import** opens the review drawer and imports. Only the first matching URL is used; `/download` links, other origins, invalid templates, hard-blocked templates, and fetch failures fall back to ordinary messages with no card and no credential leakage.
- `bot-template-starter-prompts`: Import stores the template's starter prompts on `BotCreated` (`bots.starter_prompts_json`); the imported Bot's empty Chat shows them in order immediately, with `chat_suggestions` returning `from_model: false`, `from_template: true`, and making zero model calls. A Bot without starter prompts keeps the existing dynamic suggestion path.
- `bot-template-cli`: `neha bot template export <bot> [--raw] --out <file>` (draft by default, sourced fields with `--raw`), `neha bot template publish <bot> [--file <path>]`, `neha bot template status <bot>`, `neha bot template revoke <bot>` (confirmation or `--yes`), and `neha bot import <file-or-url> [--name <name>] [--computer <computer>] [--yes]`. `publish` and `status` print the public link to its owner as requested; the token never enters logs, events, or the public page. The CLI refuses publish on a Local Space, maps the two URL errors above, and enables only recommended Plugins the Space already has enabled.

## How to get to it (user POV)

- In the browser, open an ordinary Bot's settings → **Share → Send a copy** → **Ask <Bot> to prepare one**; the Bot's 1:1 Chat receives the request and posts the draft Card → **Share a copy** / **Review copy** → edit/uncheck → **Save copy file**. The Primary Bot's settings have no template-sharing entry.
- With the Hosted public origin configured, the draft review drawer shows **Publish** or **Update link** → Copy link / QR. Bot settings → **Public template link** shows the active link, QR, **Published**, **Update template**, and **Revoke link**; **Revoke link** needs the inline confirmation and leaves **Revoked**.
- **New Bot → From template** opens **Create from template**: **Import from file** (a `.neha-bot` picker or drop) or **Paste link** → **Check link**; the **Review template** page's **Create Bot** creates the Bot and opens its Chat. **Import Bot** stays on the Primary Bot's Import Card drawer. Empty Chat starter prompts appear immediately.
- In a Hosted Space, paste a public template link in the 1:1 Chat with the Primary Bot; an Import Card appears instead of a reply.
- CLI: `neha bot template export`, `publish`, `status`, `revoke`, and `neha bot import`. Public origin setup is the same as [Pages](../../../../docs/pages.md#public-read-only-link) and [Storage](../../../../docs/storage.md#public-page-origin); see [docs/bot-templates.md](../../../../docs/bot-templates.md) for the user guide.

## Driving it with control-neha

Local offline export/import (no public origin; no Docker needed for Local):

```bash
STATE=/tmp/neha-bot-template-local.json
EVIDENCE=/tmp/neha-bot-template-local
export NEHA_CREDENTIAL=/tmp/neha-bot-template-local-cred.json
node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE" --username verify-owner
ORIGIN=$(node -e 'console.log(JSON.parse(require("node:fs").readFileSync(process.argv[1],"utf8")).origin)' "$STATE")
MOCK=$(node -e 'console.log(JSON.parse(require("node:fs").readFileSync(process.argv[1],"utf8")).mockUrl)' "$STATE")
mkdir -p "$EVIDENCE"
NEHA_PASSWORD=verify-owner-password node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- login --url "$ORIGIN" --name verify-owner
NEHA_PROVIDER_KEY=sk-mock node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- provider add --base-url "$MOCK" --model smoke-model --default-model smoke-model
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- bot create Cart --instructions "Keep lists short."
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- bot template export Cart --raw --out "$EVIDENCE/cart.neha-bot"
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- bot import "$EVIDENCE/cart.neha-bot" --name "Cart Copy" --yes
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- bot template publish Cart --file "$EVIDENCE/cart.neha-bot"
```

Assert: export exits 0, writes one JSON document with `"format": "neha-bot-template"`, `"version": 1`, the Bot's name and instructions, and no `note`/`user`/`group`/Vault keys; the import prints `Imported Bot ... (Cart Copy)` and creates its Chat; `publish` exits non-zero on the Local Space (no public link); in the browser, an ordinary Bot's settings shows **Share → Send a copy**, the Primary Bot's does not, and no **Public template link**, Publish button, or QR appears. The bundled mock Model only calls `write_file`; for the draft Card choose **Share → Send a copy** → **Ask <Bot> to prepare one** with a scripted mock or real Provider that calls `bot_template_inspect` then `bot_template_stage`, and confirm `[data-bot-template-card="draft"]`, the **Share a copy** / **Review copy** drawer, per-item unchecking, soft-warning confirmation, and **Save copy file**.

Hosted public link and URL import (explicit loopback test config; needs PostgreSQL/Docker or `NEHA_DATABASE_URL`):

```bash
PORT=38128
STATE=/tmp/neha-bot-template-hosted.json
EVIDENCE=/tmp/neha-bot-template-hosted
export NEHA_PUBLIC_PAGES_ORIGIN="http://127.0.0.1:$PORT"
export NEHA_ALLOW_PRIVATE_ENDPOINTS=true
export NEHA_CREDENTIAL=/tmp/neha-bot-template-hosted-cred.json
node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --hosted single --port "$PORT" --with-mock-model
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE" --username verify-owner@example.test
MOCK=$(node -e 'console.log(JSON.parse(require("node:fs").readFileSync(process.argv[1],"utf8")).mockUrl)' "$STATE")
mkdir -p "$EVIDENCE"
NEHA_PASSWORD=verify-owner-password node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- login --url "http://localhost:$PORT" --name verify-owner@example.test
NEHA_PROVIDER_KEY=sk-mock node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- provider add --base-url "$MOCK" --model smoke-model --default-model smoke-model
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- bot create Cart --instructions "Keep lists short."
cat > "$EVIDENCE/cart.neha-bot" <<'JSON'
{"format":"neha-bot-template","version":1,"name":"Cart","description":"A small cart helper.","instructions":"Keep lists short.","guidelines":["Prefer short answers."],"starter_prompts":["Plan my week","Summarize notes","Draft an email"],"skills":[],"recommended_plugins":[],"setup_notes":[]}
JSON
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- bot template publish Cart --file "$EVIDENCE/cart.neha-bot"
```

Capture the printed `http://127.0.0.1:$PORT/t/<token>` as `URL`, then assert:

- Anonymous GET `$URL` (`curl -sS -D "$EVIDENCE/public.headers" "$URL" -o "$EVIDENCE/public.html"`, no cookie) answers `200` with no `Set-Cookie`; the HTML contains **Copy import link**, **Download .neha-bot**, the `neha bot import <link>` command, the three starter prompts, and **What's inside**, and contains no source Space name or owner email.
- Anonymous GET `$URL/download` answers `200` with `Content-Type: application/vnd.neha.bot-template+json` and an attachment `Content-Disposition`; its bytes equal the bytes from `$URL` with `Accept: application/vnd.neha.bot-template+json`, and parse to the fixture's `format`, `version`, and `name`.
- `neha bot import "$URL" --name "Cart Imported" --yes` exits 0 and prints `Imported Bot`; its Chat opens in the browser with the three starter prompts immediately, while the mock Model's `/health` `requests` count (at `${MOCK%/v1}/health`) stays unchanged (no model call). The imported Bot has no Allow rules, Automations, Vault grants, or Computer MCP servers.
- In the browser at `http://localhost:$PORT`, an ordinary Bot's settings shows **Public template link** with the link, copy, QR, **Published**, **Update template**, and **Revoke link**; its **Share → Send a copy** sheet opens the shared draft review with **Publish** / **Update link**; `New Bot → From template → Paste link` with the pasted link also previews and creates a Bot (the review shows **Template contents** expanded and lists scripts without running them); pasting `$URL` in the Primary Bot's 1:1 Chat posts an Import Card rather than a reply, and clicking **Import** → **Import Bot** creates the Bot.
- Update: edit the fixture description and call `neha bot template publish Cart --file "$EVIDENCE/cart-v2.neha-bot"`; `neha bot template status Cart` keeps the same URL, the public page shows the new description and not the old one, and `/download` bytes change.
- Revoke/delete: `neha bot template revoke Cart --yes` makes `curl -s -o /dev/null -w '%{http_code}' "$URL"` answer `404` and `status` print `Revoked`; re-publish mints a different URL; `neha bot delete Cart --yes` makes that URL answer `404`, and `blobs/public-templates/<sha256(token)>.json` is gone from the Space home (along with the sealed token and `bot_template_links` row).
- URL errors: `neha bot import "$URL" --yes` after revocation (or a bad token) prints `This template link is no longer available.` and exits non-zero. In a Hosted launch without `NEHA_ALLOW_PRIVATE_ENDPOINTS=true` (same `NEHA_PUBLIC_PAGES_ORIGIN`, publish still works), importing its own loopback link prints `This link cannot be fetched from this Space. Open it in a browser, download the .neha-bot file, and upload it here instead.` and creates no Bot. A public `http://` URL also fails with that message; every redirect is re-checked and the fetch is capped at 3 redirects, 15 seconds, and 2 MiB.

Automated companions when the binary is built: `cargo nextest run --locked --all-features -p neha-space bot_template_fetch public_template` (SSRF, redirects, size, timeout, preview/import, page security) and the `suggestions` tests for the zero-model starter-prompt path.

## Gotchas

- The default outbound policy refuses loopback and private targets (including metadata addresses). A local Hosted run needs `NEHA_ALLOW_PRIVATE_ENDPOINTS=true` for URL import of its own loopback link and `NEHA_PUBLIC_PAGES_ORIGIN=http://127.0.0.1:<port>` (different host from the `http://localhost:<port>` Space origin; `localhost` collides and refuses startup). Do not weaken production policy for a test; without the opt-in the URL error path is the right assertion.
- Local never publishes: even with `NEHA_PUBLIC_PAGES_ORIGIN` or `[public_pages]` set, a Local Space shows no Publish/link/QR and refuses `neha bot template publish`; sharing stays offline with **Save copy file**.
- The Primary Bot cannot be shared as a template or published. Its 1:1 Chat only turns a matching public-origin `/t/...` link into an Import Card; it does not run a model on that message. Non-matching origins, `/download` links, invalid/hard-blocked templates, and fetch failures are ordinary messages.
- Import grants no authority: 0 Allow rules, 0 Automations, 0 Vault grants, no Computer MCP servers, and no script run. Recommended Plugins already enabled in the Space are selected by default; an installed-but-disabled Plugin waits for an Admin, and an uninstalled official Plugin can only be installed by an Admin from the app. In a `[skills] instructions_only` Space, imported Skill scripts stay as text and do not run.
- Public template snapshots are named `public-templates/<token-hash>.json`, not content-addressed; updating replaces the bytes at the same URL while the old URL stays stable, and revoking or deleting the Bot removes the object immediately. The raw token appears only in the link, the Space's sealed secret, and the owner's link readback; the event stream, logs, and public page carry only the token hash.
- `NEHA_PUBLIC_PAGES_ORIGIN` also gates public template links; setting it defaults `allow_public_page_links` to true unless `NEHA_ALLOW_PUBLIC_PAGE_LINKS=false` (or `allow_public_page_links = false`). The origin must differ from the Space origin, deployment root, and Space wildcard. `control-neha.mjs launch --hosted` requires an explicit `--port` and PostgreSQL (Docker or `NEHA_DATABASE_URL`).
- The bundled `control-neha.mjs` mock Model only issues `write_file`, so it cannot curate a draft Card on its own; use a scripted mock/real Provider that calls `bot_template_inspect` and `bot_template_stage`, or exercise export/publish with `--raw` and `--file` plus browser import (file or pasted URL).
- `neha bot import` in a script needs `--yes`; a non-terminal stdin without it refuses rather than creating a Bot. The CLI enables only recommended Plugins the Space already has enabled and never installs missing Plugins.
