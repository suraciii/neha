# Pages

## Sub-features

- `page-viewer`: The owner's Page viewer has one **Share & export** (or **Export** in a solo Local Space) popover with **Download HTML** and **Print or save as PDF**, a **Fullscreen** presentation toggle, and a `…` menu with **Rename** and **Delete**. Non-owners see Back and the title only.
- `docked-page`: On a wide screen (at least 1080px), opening a Page Card docks the Page beside its Chat; the Chat composer and draft stay usable, and a saved new version refreshes the Page in place. A narrow screen or an open Thread uses the full overlay.
- `page-print`: **Print or save as PDF** opens an overlay iframe at `/api/pages/<id>/print?v=<version>`: the Space serves the Page HTML with its controlled `window.print()` trigger under `sandbox allow-scripts allow-modals` and `frame-ancestors 'self'`. The viewer never renders Page HTML in the client document.
- `page-public-link`: Only a hosted, non-Local Space with `NEHA_PUBLIC_PAGES_ORIGIN` and `NEHA_ALLOW_PUBLIC_PAGE_LINKS=true` (or `[public_pages]`) shows **Public read-only link** in the popover. **Enable public link** publishes `public-pages/<sha256(token)>.html`, shows the link, **Copy link**, and its QR code; **Revoke public link** confirms twice and removes it. The raw token stays in the sealed secret `page-public-link:<page>` and is never in events or command results; the client refreshes `page_show` after enable/revoke. `/p/<token>` on the public origin is cookie-less, DB-free, sandboxed, `noindex`/`noarchive`, and visits no other Space route. Local never shows the control or accepts the commands.
- `page-exports`: Offline HTML downloads through `/api/pages/<id>/download`; rename/delete use the existing Page commands. Derived first-page previews live in the shared `derived/page-preview/<sha256>.png` cache.

## How to get to it (user POV)

- Have a Bot save a Page from its real shell: `printf %s '<h1>Q3 Report</h1>' > report.html && neha page save --file report.html --title "Q3 report"`. The Chat posts a Page Card showing the title and version.
- Select the Page Card. On a 1440px viewport the viewer docks on the right and `.chat--page` appears; the composer remains visible. **Share & export** opens one dialog with the export group; a solo Local Space hides the sharing group and the public-link section and labels the trigger **Export**.
- Choose **Download HTML** and confirm the downloaded file begins with the Page HTML. Reopen the menu, choose **Print or save as PDF**, and confirm `.page-print__frame` points at `/api/pages/<id>/print?v=<version>` and the response has the controlled print trigger and `allow-modals`; **Close** returns to the viewer.
- Open `…` (**More actions**) to confirm **Rename** and **Delete**; renaming updates the viewer title. Ask the Bot to save the Page again and confirm the docked viewer switches to **Version 2** and the revised iframe content without closing.
- Select **Fullscreen**: `.page-viewer--presenting` fills the viewport. Escape exits presentation while keeping the viewer; a second Escape closes the viewer.
- For a public link, configure a separate origin:

  ```toml
  [public_pages]
  origin = "https://pages.example.com"
  allow_public_page_links = true
  ```

  or `NEHA_PUBLIC_PAGES_ORIGIN` / `NEHA_ALLOW_PUBLIC_PAGE_LINKS`. The origin must differ from `NEHA_PUBLIC_URL`/the Space origin, `https://` (loopback `http://` is accepted for tests), and its proxy must forward only that Host to the same Space listener. Enable in the viewer; open `/p/<token>` in a signed-out browser context and confirm the Page HTML; revoke and confirm the URL answers 404 immediately.

## Driving it with control-neha

```bash
STATE=/tmp/neha-pr2-state.json
EVIDENCE=/data/workspaces/neha-project-context/evidence/2026-12-19-page-delivery-pr2
node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --binary target/debug/neha --ui ui/dist
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"
node "$EVIDENCE/verify-pr2.mjs" "$STATE" "$EVIDENCE" "$PWD"
node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

CLI entry points (`crates/neha-app/src/cli/pages.rs`): `neha page show <id>` (owner sees `public_link.url` only there), `neha page share <id> --public` (prints the URL), `neha page share <id> --revoke-public`, `neha page list --bot <bot>`, `neha page get <id>`, `neha page save --file <path> [--title <title>] [--page <id>]`.

HTTP entry points (`crates/neha-space/src/server/files.rs`, `public_pages.rs`): authenticated `/api/pages/<id>/content`, `/print`, `/download`; public `GET /p/<token>` on the public origin only. Print answers `Cache-Control: no-store`; public snapshots are `public, max-age=30`. `/api/files/staging` and `/api/files/staging/<staging>/promote` expose S3 direct uploads when `file_staging_v1` is advertised; `/api/files/<id>` answers a plain attachment GET with a 302 to a signed read URL on S3 (inline/Range/conditional stay proxied).

## Gotchas

- A Local Space never enables public links even if `[public_pages]` names an origin; the CLI `page share --public` refuses with a forbidden error. A public origin equal to the Space origin refuses startup.
- Hosted/Standalone public routing covers a single-Space (`SingleOrigin`) deployment; a Multi-Space/Cluster deployment needs a deployment-level origin→Space mapping not present in this version (it still advertises the flag, so do not verify multi-Space public links as supported).
- The first shell action on a new Local Computer raises the first-use card in Chat; answer **Only VisionBot** (or **Allow all Bots on …**) before the Bot can run `neha page save`.
- Printing relies on `window.print()` inside the Space-served print document; headless Chromium cannot show the native dialog, so verify the served document, CSP, overlay, and close path instead.
- Page HTML never enters the client document; checks against the sandboxed iframe or `/content` response are the right evidence, not DOM injection.
- Bucket CORS is needed only for browser `PUT` direct uploads (absent CORS, the UI falls back to the streamed upload). Same-origin script fetches (`Sec-Fetch-Mode: cors` or `?stream=1`, used by MCP Cards) stay streamed; attachment navigations redirect to the signed S3 read.
