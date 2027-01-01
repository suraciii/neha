# Pages

[English](pages.md) | [简体中文](zh-CN/pages.md)

A Page is a durable HTML report a Bot makes for you in a Chat. Unlike a File, a Page has a title, versions, and its own sharing. The Bot writes its content; you own it and decide who reads it.

![Neha desktop view showing an inline custom Card beside an interactive Page](assets/hero-desktop.webp)

For a quick inline structured summary right in the Conversation—metrics, key-value details, status badges, progress meters, local tabs, collapsible sections, copy or composer follow-up actions, links, and images from the Conversation—a Bot can post a declarative view Card with `present_card` instead. A detail row or footer action can open an `https:`, loopback `http:`, or `mailto:` target, and a Card can show up to four PNG, JPEG, WebP, or GIF images that belong to the same Conversation. A Card never embeds a remote image or runs code. For inline diagrams and data charts right inside a Message, Canvas, or Card, a Bot can write fenced ```` ```mermaid ```` blocks (`flowchart`, `sequence`, `state`, `class`, `er`) or fenced ```` ```vega-lite ```` JSON charts with inline `data.values`; readers can toggle between the rendered visual and its source or copy the source directly, while invalid or oversized blocks fall back to plain code. Use a Page when the result needs multi-section custom HTML, versions, sharing, or offline HTML/PDF export.

## Interactive views (experimental)

An interactive view is a self-contained HTML, SVG, and JavaScript mini-app that a Bot posts directly in the Chat timeline, between the inline cards and diagrams above and a durable Page. Turn on **Interactive views** in **Settings → Experimental features** for your account; the toggle is personal, and an Operator can lock it off for the deployment. [Feature toggles and experimental features](features.md) covers the CLI and deployment settings.

With the toggle on, a Bot can call `present_widget` to post a calculator, simulator, filterable explorer, live chart, or custom diagram. A view runs offline with no network access: it cannot load external URLs or reach the Space, and a navigation attempt pauses it until you reload. The Bot can request the bundled offline `chart.js`, `katex`, and `d3` libraries, pass an initial height between 120 and 560 pixels (the view sizes to its content afterward), and inherit Neha's theme or use an isolated canvas. One Run can post at most two interactive views.

Each view's header offers **Expand** and **Export HTML**, plus **Save as Page** when you can post in the Chat. **Expand** opens a larger overlay; Escape or **Close expanded view** returns to the timeline. **Save as Page** creates a Page in the same Chat owned by you, with the Page defaults: private to its owner in a Chat and Group access in a Group. **Export HTML** downloads a standalone offline `.html` file. A view can also offer its own controls: copy text, download a CSV, JSON, text, or Markdown file, open a link after you confirm it, or propose a message that you send, edit, or dismiss before it reaches the Bot.

Interactive views are experimental and may change or be removed. Turning the feature off stops new views immediately, while views already posted in a Chat stay readable. In plain-text channels such as WeChat and Telegram, a view arrives as its title and description with a prompt to open Neha instead of interactive content.

## Ask for a Page

Ask the Bot for a report in its Chat:

```text
Make me a one-page Q3 report with the numbers in the table and a short summary.
```

The Bot writes the HTML in its working directory and saves it with `neha page save`. The first save posts a Page Card in the Chat. Choosing the Card opens the Page.

Ask the Bot to update the same Page when the numbers change. It saves a new version, and the Card says **New updates available**. The Card always opens the current version; the Chat itself is not changed.

## Read a Page

On a wide screen the Page fills the main area and Back returns to the Chat. On a phone it fills the screen and the same Back control returns.

A Page runs sandboxed. Its inline styles and scripts work, but it cannot load the network, reach the Space, open forms or popups, or navigate the client. Pages that need a resource from another site cannot use it.

## Export, present, or print

Every reader can download the current version as one offline `.html` file or choose **Print or save as PDF** from the viewer's export menu. The owner opens **Share & export**; a non-owner reader gets **Export** with download and print only, and in a one-person Local Space the owner's trigger is also **Export** with share and public-link sections hidden. Printing goes through a Space-served print document (`/api/pages/<id>/print`) with a controlled print trigger, so the whole Page prints without the viewer's controls. The Page content stays in a sandboxed frame; the client document never renders it.

The full-screen control turns the Page into a presentation filling the viewport. Escape exits the presentation first, and the next Escape closes the viewer. On a wide screen the viewer can also dock beside the Chat as a split pane; the Chat keeps its composer and draft, and the Page refreshes in place when a new version is saved. A narrow screen keeps the full overlay and Back.

The `…` menu holds **Rename** and **Delete** for the owner. Non-owner readers get Back, Export, and Fullscreen, without rename, delete, or sharing controls.

## Share a Page

A new Page in a Chat is private to its owner. A new Page in a Group starts with Group access: every member of that Group can read it.

Choose **Share** in the Page viewer and pick one:

- **Private** — only you.
- **People** — you and the Space members you name.
- **Space** — everyone in the Space.

In a personal Local Space, the Page viewer hides **Share** and the access label; the owner still renames and deletes Pages.

The viewer and `neha page share` offer these three choices, not Group. A Page authored in a Group starts on Group access, and choosing Private, People, or Space moves it off Group access; the owner cannot choose Group access from the client.

A person who can read the source Chat does not get the Page automatically, and neither does everyone who can use the Bot. Someone without access sees a private Card with no title.

Sharing takes effect on the next read. Removing someone closes their Page and blocks its HTML.

### Public read-only link

A Hosted deployment — Standalone or Cluster, one Space or many — can let a Page's owner publish the current version as a read-only public link. The deployment must name a separate public origin with `NEHA_PUBLIC_PAGES_ORIGIN` (or `[public_pages].origin` in the Space's `config.toml`); configuring an origin makes `allow_public_page_links` default to `true` unless `NEHA_ALLOW_PUBLIC_PAGE_LINKS=false` (or `allow_public_page_links = false`) is set explicitly, while without an origin public links default to `false`. Without an origin or with the switch turned off, and always in a Local Space, the viewer shows no public-link control and the command is refused. A Local Space keeps offline HTML and PDF export and never uploads a public snapshot.

The link is `/p/<token>` in a Standalone SingleOrigin deployment. A multi-Space Subdomain deployment and every Cluster deployment use `/p/<space_id>/<token>`, where `<space_id>` is the immutable Space id: changing the Space's address never breaks a published link, and the public origin routes through the Space directory to the Space that owns the snapshot without a cross-Space token index. In a Cluster, each Gateway reads `NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN` (falling back to the shared `NEHA_PUBLIC_PAGES_ORIGIN`). The public origin must be a different host from the Control Plane domain and, in a multi-Space deployment, outside the `<address>.<domain>` Space wildcard; startup refuses a colliding origin so a public Page never shares cookies with the Console or a Space. [Storage](storage.md#public-page-origin) covers the origin and proxy setup.

When it is offered, **Share & export** has a **Public read-only link** section: **Enable** publishes a snapshot and shows the link, a copy button, and a QR code; **Revoke** asks for a second click and removes the published copy immediately. Anyone with the link can read that snapshot without signing in. The link reads the Page's current version each time the owner enables or a Bot saves a new version, and a revoked or deleted Page stops answering at once. If a Member leaves and a shared Page transfers to the Owner, its public link is revoked with the transfer.

The raw token appears only in the link and in the owner's sealed Space secret, never in the record, a command result, or the log. Enabling returns the command's Page write result without a link; the client reads the link back with `page_show`. The public origin serves only public snapshot routes: no Space API, cookies, or signed-in routes. Its response is sandboxed, `noindex`/`nofollow`, sends no referrer, and does not touch the database or cookies. The Space's own origin never serves the public route.

A public Bot template link shares the same public origin and isolation under its own route: `/t/<token>` in a Standalone SingleOrigin deployment or `/t/<space_id>/<token>` in a multi-Space Subdomain or Cluster deployment, with `/download` for the `.neha-bot` file. It serves a read-only snapshot of the template without exposing the source Space, and its owner can update it in place, revoke it, or end it by deleting the Bot. [Bot templates](bot-templates.md) covers sharing, publishing, and importing.

## Rename or delete

The owner can rename a Page in the viewer or its `…` menu. A rename changes the title without adding a version.

Deleting a Page removes it from every reader, revokes its shares and public link, deletes the public snapshot and sealed token, and makes its Cards unavailable. The Space keeps the stored HTML; no reader can reach it.

## In the Bot's Library

Select the Bot's name in the Chat header to open the overview, then choose **Library**. It lists the Pages you can read and the Files the Bot delivered in your Chats. Filter it to All, Pages, Files, or Shared; a personal Local Space omits Shared.

Pin an item to keep it at the top. A pin belongs to you, not to the Page or the Space: it follows your account to every device and the CLI, and you may pin up to 50 items in one Library. A pin never outlives its item: deleting a Page or File, or losing access to it, drops it from your pinned rows. The remaining rows fall into Today, This week, and Older. Opening a Page from the Library uses the same viewer and its current version.

The Library has its own search box when it holds at least one item. It filters the loaded Pages by title and Files by name while keeping the type narrowing; clearing it restores the pinned and time groups.

## From the CLI

```bash
neha page list --bot "$BOT_ID"
neha page list --bot "$BOT_ID" --json
neha page show "$PAGE_ID"
neha page show "$PAGE_ID" --json
neha page get "$PAGE_ID" --out report.html
neha page get "$PAGE_ID" > report.html
neha library pin --bot "$BOT_ID" --page "$PAGE_ID"
neha library unpin --bot "$BOT_ID" --page "$PAGE_ID"
neha library pin --board "$BOARD_ID" --file "$FILE_ID"
neha page share "$PAGE_ID" --people "$USER_ID"
neha page share "$PAGE_ID" --space
neha page share "$PAGE_ID"
neha page share "$PAGE_ID" --public
neha page share "$PAGE_ID" --revoke-public
neha page rename "$PAGE_ID" "Q3 report"
neha page delete "$PAGE_ID"
```

A User's credential can read, download (`neha page get` / alias `download`), and manage a Page; only a Bot's shell creates or updates its content (`neha page save`). `neha page list` and `neha page show` print human-readable output by default and JSON with `--json` (including your pins in `neha page list --bot --json`). `neha page get` writes to `--out <PATH>` (`-` or omitted writes raw HTML to stdout for a User, or to the Workspace in a Bot's shell). `neha library pin` and `neha library unpin` take `--bot` or `--board` for the Library and `--page` or `--file` for the item; add `--json` to print the answer.

## Limits

- A Page version is at most 2 MiB.
- A title is at most 200 bytes.
- A Page has no Group sharing and no older-version viewer.
- One Library keeps at most 50 pins for one User.
