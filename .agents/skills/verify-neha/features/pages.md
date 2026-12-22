# Pages

## Sub-features

- `page-viewer`: Every reader gets **Download HTML**, **Print or save as PDF**, and **Fullscreen**. The owner (non-solo: **Share & export**; solo Local: **Export**) also gets sharing settings and public-link controls in that popover and a `…` menu with **Rename** and **Delete**; non-owner readers get the **Export** popover with download/print only and no rename/delete/share/public-link controls.
- `docked-page`: On a wide screen (at least 1080px), opening a Page Card docks the Page beside its Chat; the Chat composer and draft stay usable, and a saved new version refreshes the Page in place. **Fullscreen** from a docked Page covers the entire viewport (the Chat becomes inert) and Escape restores the docked split. A narrow screen or an open Thread uses the full overlay.
- `page-print`: **Print or save as PDF** opens an overlay iframe at `/api/pages/<id>/print?v=<version>`: the Space serves the Page HTML with its controlled `window.print()` trigger before `</body>`/`</html>` (or appended to a fragment) under `sandbox allow-scripts allow-modals` and `frame-ancestors 'self'`. The viewer never renders Page HTML in the client document.
- `page-public-link`: Any non-Local Space with `NEHA_PUBLIC_PAGES_ORIGIN` (which defaults `allow_public_page_links` to `true` unless `NEHA_ALLOW_PUBLIC_PAGE_LINKS=false` or `allow_public_page_links = false` is set in `[public_pages]`) shows **Public read-only link** in the popover. **Enable public link** publishes `public-pages/<sha256(token)>.html`, shows the link, **Copy link**, and its QR code; **Revoke public link** confirms twice and removes it. The raw token stays in the sealed secret `page-public-link:<page>` and is never in events or command results; the client refreshes `page_show` after enable/revoke. A Standalone `SingleOrigin` Space serves `/p/<token>`; Subdomain and Cluster deployments serve `/p/<space_id>/<token>` through the owning Space (Cluster: the Gateway routes by Space id). On the public origin the route is cookie-less, DB-free, sandboxed, `noindex`/`noarchive`, and visits no other Space route. A Local Space never shows the control or accepts the commands.
- `page-exports`: Offline HTML downloads through `/api/pages/<id>/download`; rename/delete use the existing Page commands. Derived first-page previews live in the requester-scoped, first-writer-wins `derived/page-preview/<requester-id>-<sha256>.png` cache.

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

  or `NEHA_PUBLIC_PAGES_ORIGIN` / `NEHA_ALLOW_PUBLIC_PAGE_LINKS`. The origin must differ from `NEHA_PUBLIC_URL`/the Space origin and (in Subdomain/Cluster) must be outside the deployment root and `*.<domain>` wildcard, `https://` (loopback `http://` is accepted for tests); its proxy forwards only that Host to the Space listener (Subdomain/Cluster: to the Gateway). Enable in the viewer; open `/p/<token>` (Standalone SingleOrigin) or `/p/<space_id>/<token>` (Subdomain/Cluster) in a signed-out browser context and confirm the Page HTML; revoke and confirm the URL answers 404 immediately. Public Bot template links reuse this origin and isolation under `/t/...`; [bot-templates.md](bot-templates.md) covers them.

## Driving it with control-neha

```bash
STATE=/tmp/neha-pr2-state.json
EVIDENCE=/tmp/neha-pr2-evidence
node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --binary target/debug/neha --ui ui/dist
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"
node "$EVIDENCE/verify-pr2.mjs" "$STATE" "$EVIDENCE" "$PWD"
node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

CLI entry points (`crates/neha-app/src/cli/pages.rs`): `neha page show <id> [--json]` (human-readable by default, JSON with `--json`; owner sees `public_link.url` only there), `neha page share <id> --public` (prints the URL), `neha page share <id> --revoke-public`, `neha page list --bot <bot> [--json]` (human-readable by default, JSON with `--json`), `neha page get <id> [--out <path|->]>` (alias `download`; available to both normal Users via `/api/pages/<id>/download` and Bot shells), `neha page save --file <path> [--title <title>] [--page <id>]`.

HTTP entry points (`crates/neha-space/src/server/files.rs`, `public_pages.rs`): authenticated `/api/pages/<id>/content`, `/print`, `/download`; public `GET /p/<token>` (Standalone SingleOrigin) and `GET /p/<space_id>/<token>` (Subdomain/Cluster) on the public origin only, with a mismatched `space_id` answering 404. Print answers `Cache-Control: no-store`; public snapshots are `public, max-age=30`. Public Bot template routes (`crates/neha-space/src/server/public_templates.rs`) are `/t/<token>` and `/t/<space_id>/<token>` with a `/download` suffix, served on the same public origin with the same host and Space checks. File uploads use only `POST /api/chats/<chat>/files`; `/api/files/<id>` always streams `200`/`206`/`304`/`416` through the Space and never redirects to S3. Inline File responses send a canonical allowlisted `Content-Type`, `nosniff`, and a no-script CSP; PDFs additionally send `X-Frame-Options: SAMEORIGIN` with `default-src 'none'; object-src 'self'; frame-ancestors 'self'; script-src 'none'`.

## Gotchas

- A Local Space never enables public links even if `[public_pages]` names an origin; the CLI `page share --public` refuses with a forbidden error. A public origin equal to the Space origin refuses startup.
- Multi-Space Subdomain and Cluster public routing is keyed by the immutable `space_id` in `/p/<space_id>/<token>` and `/t/<space_id>/<token>`; `NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN` (falling back to `NEHA_PUBLIC_PAGES_ORIGIN`) configures the Gateway's public host. A public origin on the deployment root or inside the `*.<domain>` wildcard is refused at startup/config validation. Public origin hosts serve only `/p/...` and `/t/...`; all other paths answer 404.
- The first shell action on a new Local Computer raises the first-use card in Chat; answer **Only VisionBot** (or **Allow all Bots on …**) before the Bot can run `neha page save`.
- Printing relies on `window.print()` inside the Space-served print document; headless Chromium cannot show the native dialog, so verify the served document, CSP, overlay, and close path instead.
- The print layer preflights `/api/pages/<id>/print?v=<version>` and shows the print error instead of mounting an HTTP error document; its iframe stays `sandbox="allow-scripts allow-modals"` (no `allow-same-origin`). The injected document posts `neha.page-print.ready` before `window.print()` and `neha.page-print.done` from its own `afterprint`; the layer accepts only messages whose source is that iframe and closes on done.
- Page HTML never enters the client document; checks against the sandboxed iframe or `/content` response are the right evidence, not DOM injection.
- PDF inline responses must be checked in a real Chromium/Electron window: an iframe response alone is not proof that Chromium's PDF viewer painted. HTML/SVG and comma-smuggled media types stay rejected; every inline response emits a canonical allowlisted Content-Type and no-script CSP.
- Android WebView downloads a Page HTML through an absolute same-origin `/api/pages/<id>/download` URL, not a `blob:` URL; regular browsers/Electron keep the Blob download path and content-route fallback.
- File bytes need no bucket CORS: every upload and download uses the Space's single streaming route on Local and S3. There is no `file_staging_v1` capability, staging route, presigned File read, or `?stream=1` mode.
