# Client

The Space-served web app reached over HTTP and one WebSocket. [design.md](design.md) owns technical boundaries, [design-system.md](design-system.md) owns visual rules, and [desktop/product.md](desktop/product.md) and [android/product.md](android/product.md) own native shells.

## Authority

Owned by client. Reaches a Space through the Command surface ([Space](../space/design.md)) and presents [Identity](../identity/product.md), [Messaging](../messaging/product.md), [Bot](../bot/product.md), [Computer](../computer/product.md), [Model](../model/product.md), [Billing](../billing/product.md), [Plugin](../plugin/product.md), [Library](../library/product.md), [Board](../board/product.md), [Chat channel](../channel/product.md), and [Vault](../vault/product.md).

## Laws

1. The Space serves the browser client from its own origin.
2. Session tokens live only in `HttpOnly` cookies and MUST NOT enter JavaScript state, local storage, or URLs.
3. Only Chats, Groups, Boards, and Bots the signed-in User can read appear.
4. A browser client reaches one Space at a time; multi-Space Deployments also serve Control Plane views at the root origin.

## Deployment entry

- **Single-Space (`SingleOrigin`)**: One-step setup creates the first Account and `default` Space, then opens first run. One origin serves Control Plane and Space without `/__auth` or **Your Spaces**, and Hosted SingleOrigin also serves `/admin` for its Operator (Local exposes no `/admin`).
- **Multi-Space (`Subdomain`)**: Root serves sign-in, **Your Spaces**, Account security, and `/admin`. Spaces use `/__auth`; signed-out Spaces redirect to root `/login` and return after sign-in, stopping on error.
- **Sign-in & invitations**: Space invitations keep secrets in the URL fragment and work signed in or out ([Identity](../identity/product.md)). External provider buttons render in order; `password_login` false hides password, registration, and reset forms.
- **Phone sign-in (`<= 900` CSS pixels)**: Centers mark, tagline, form, and decorative Bot pictures hidden from assistive technology. Reduced motion stops them; short viewports drop them.
- **Browser connect (`/connect`)**: Signed-out page (signed-in opens `/`) showing Connect, 8-character code, countdown, polling, Retry, and `/login`. Approved phones see a dismissible **Add to Home Screen** hint unless installed or notifications are granted.
- **Your Spaces**: Lists Spaces with Rename, owner Delete (typed-name confirm; stop, quota release, 7-day retention, Operator restore), and Member Leave (shared Pages move to Space Owner). **Join a Space** accepts links or relative paths in place (auto-opens empty with zero quota); **Make a Space** auto-opens empty with quota.
- **Background departure**: A `503 cleanup_pending` answer on Leave or Member removal succeeds with a background-cleanup notice and never restores the row.
- **Space chip & title**: Roster chip names the Space (directory name, host fallback; Local keeps host); multi-Space opens **Your Spaces**, **Join a Space**, **Space settings**, and Operator **Admin Console**. Window title reads `{name} — Neha`, or `({n}) {name} — Neha` while `n` Bots wait.
- **Operator `/admin` (tabs & System)**: Multi-Space offers Invitations, Accounts, Spaces, Models, Credits, and System; Hosted SingleOrigin offers Accounts, Access, and System (Local exposes none). System shows read-only server config and mail test (plus Hosted Compute on Hosted SingleOrigin with Workers).
- **Operator `/admin` (Accounts & Spaces)**: Shows metadata only, blocking self/Operator disable and self Authenticator reset. Deleted Spaces offer confirmed Restore (ending old credentials) and **Release address**.
- **Operator `/admin` (Models & Credits)**: Models manages Deployment Providers (preview with manual fallback), published Models, prices, default, and pause (spec edits omit unchanged prices). Credits manages spend splits, grants, initial credit, Deployment Usage, and Hosted Compute rate/pause (60s stop notice).

## First run

- **Trigger**: Opens only after initial workspace reads succeed with no default Model. Read errors show Retry and never mimic an empty Space; failed rereads keep prior lists.
- **In-chat onboarding**: With First Bot on, Neha's real Chat opens directly (even on phones without restored history) with a non-persisted Provider card over a locked composer. Admin connects a Space Provider to unlock in place; Members see an Admin notice and MAY connect a Personal Provider on a private Bot.
- **Fallback & recovery**: Standalone Provider setup appears only when First Bot is off or no Chats or Groups exist (never asks for a Bot name). Existing Chats with an unavailable Model keep history readable over a locked composer with inline switch or Models settings actions.

## Shell, keyboard, and web app

- **Responsive shell**: Roster beside one main area. At `<= 900` CSS pixels, shows one surface with Back, full-screen Settings, and floating Chat controls; at `<= 560` CSS pixels, `+` moves inside the composer pill.
- **Navigation**: Account menu, optional Space chip, `+` New menu (**New Bot** omitted without default Model, **New Board**, **New Group**), Search, Chats, and Groups. Foot links show active Boards (Archived toggle), **All Tasks**, **Automations**, and **Plugins**.
- **Installed web app**: Public-origin install runs standalone with safe areas, keyboard-aware composer, Back unwinding (overlays before Chat), and an offline retry shell holding no Record. Offline Local Spaces note the computer might be offline or asleep.
- **Push & Mutes**: Device Web Push is opt-in (Home Screen required on iOS/iPadOS) with content-free notices opening the source Conversation, Message, or Card ([Notification](../messaging/notification/product.md#what-starts-a-notification)). Scoped Mutes (Bot, Group, Board, Space) sync across devices without clearing unread or waiting; active desktop windows renew an [Active lease](../messaging/notification/product.md#desktop-activity).
- **Space page updates**: Compatible newer builds keep working silently without prompting or reloading, applying on next open. Only a user-triggered dynamic import missing its asset reloads once per 10s when reachable (dropping cached shell; speculative warm-ups MUST NOT reload; offline keeps cache).
- **Recovery & refusal**: Explicit recovery reloads verify `/api/shell` outside the service worker before leaving. Refused protocols show a terminal reload view with no setup or reconnect.

| Shortcut | Action |
| --- | --- |
| `Cmd/Ctrl+K` | Open Search (active in text inputs) |
| `Cmd/Ctrl+Alt+N` | Open New Bot |
| `Cmd/Ctrl+1–9` | Open Nth roster row's Chat |
| `Alt+↑` / `Alt+↓` | Previous or next Chat in roster order |
| `Escape` | Close topmost overlay and restore focus (active in text inputs) |

## The Chat list

- **Roster order**: Primary Bot pins first (wide default; phones restore history except first-run), then usable Bots by id, then revoked Chats (`No longer available`, disabled controls). Unowned Bots name their owner.
- **Authoritative attention**: Opening calibrates one `attention_list` (no Needs attention view or inbox) so unopened waits count on first paint ([Messaging](../messaging/product.md#waiting)). Only waits the User MAY answer count, counting each Bot once across roster, title, and desktop counts.
- **Row state**: Waiting overrides working (`Waiting on you: {reason}` or Plan `3/7`), else stripped-Markdown preview ([Messaging](../messaging/product.md#state)). Corner dots mark waits, unread, blocks, or missing/unavailable Models (`Needs a model`, `Model unavailable`); unread is browser-local and clears on open.
- **Row menu**: Right-click, `Shift+F10`, long press, or **…** (always visible on phone) opens the Bot menu. It offers Details, Mute/Unmute, owner Set Primary, and owner Delete (last).
- **Search**: `Cmd/Ctrl+K` or roster search finds readable Messages, File names, Bots, Groups, active and archived Boards, and Canvases grouped by kind. Supports older-match widening and mutually exclusive Bot/Group/Board, File, and time filters ([Messaging](../messaging/product.md#search)).

## A Chat

- **Timeline & Files**: Oldest first under day and 5-minute groups; Automation Messages show `Automation · <name>`. Compaction markers toggle recorded summaries without hiding Messages; `PNG`, `JPEG`, `WebP`, and `GIF` show lazy inline preview and lightbox, while other Files stay download-only ([Messaging](../messaging/product.md#files)).
- **Markdown**: Bot Messages MAY render GFM minus raw HTML and images (literal/alt text, no remote loads); User Messages and Question Cards stay literal. Code blocks show language and Copy, tables scroll locally, footnotes leave no dangling refs, and links allow only credential-free `https:` or loopback `http:` externally.
- **Header & Subagents**: Stop ends active Runs without answering waiting Cards and adds a quiet stopped row; failed Runs keep their failure Message. Active Subagents show a quiet header line with detail and per-Subagent Stop; Subagent Approvals carry their title ([Subagent](../bot/subagent/product.md)).
- **Composer**: Supports paste, drag-and-drop, `Enter` to send (`Shift+Enter` newline), and a quiet live-work caption. Follows Sending preference, except answering open Questions or queuing behind waits and active queues (showing queue count).
- **Drafts & Model capsule**: Local per-Chat drafts exclude Files; refused sends restore untouched text while unconfirmed deliveries are not restored. An inline Model capsule below the composer lets the owner switch Model or thinking in place (read-only for others; absent in Groups).
- **Activity**: Working Runs show a collapsed Activity row (Plan or step/tools, never raw arguments; expands to tools and nonzero Usage; failures auto-expand with **Open Models settings**). Ended Runs keep a folded external-call summary with a bounded sample.
- **Run details**: Enabling [Run details](#preferences) adds non-destructive overlays (**View process**, **View details**, **Recent runs** at 20/page with lazy screenshots and no raw ledger).

### Cards

Waiting Card states follow the Record with no client expiry timer; answered Cards keep their stream position.

- **Approval Card**: Offers `Allow once`, eligible `Always allow`, and `Deny`, naming target Computer or MCP server/tool ([Approvals](../bot/approvals/product.md)). Lasting rules bind to that Computer when eligible ([rule evaluation](../bot/approvals/design.md#rule-evaluation)); cross-boundary cards offer `Allow once` and `Deny` only.
- **Question Card**: Renders the question once without a duplicate text bubble, clears optional supporting text after resolution, and shows remaining time for Unattended Runs.
- **Credential request Card**: Names Bot, label, purpose, entry name, and Vault/shell warning; renders ordered schema fields with defaults (masked secrets, file upload for `multiline`) ([Vault](../vault/product.md)). Offers existing-entry reuse (one-Run or persistent), default-on `Save to your Vault` (off saves one-off), and `Save and continue`, `Grant and continue`, or `Not now`.
- **Interactive App Card**: Keeps state in fullscreen (`Escape` exits), confirms destructive calls, and hints Plugins on auth errors. Attaches silent `app_context` only to the next Message in that Chat or Thread ([Plugin](../plugin/product.md)).
- **Control request Card**: Shows the Bot's reason with `Take control` and `Not now` (withdrawing an accepted request).

### The Computer panel

- **Panel layout (`>= 1280` CSS pixels)**: Collapsible 3rd column showing Computer metadata, Workspace Copy, current work, and clickable Screen preview (collapses while Screen is open). When the Bot holds Computer Grants, a selector lists Home and granted Local or SSH Computers (tracking latest Action until chosen), keeping Home preview and Screen.
- **Computer kinds**: Worker-backed Hosted shows live awake time, rate (omitted in Local Deployments), owner Stop (idle, non-always-on), and 60-second drain notice. SSH shows `Ready`, `Connected`, or `Unreachable` with no Screen and notes remote account rights without a folder fence.
- **Screen viewport**: Inline card with Full screen on wide viewports; full-screen with Back at `<= 900` CSS pixels. Opens fitted; local zoom and pan never send input (watch: 1-finger/drag/arrows; control: 2-finger pan); names holder, refuses concurrent claims, and ignores IME composition.
- **Local Screen rules**: The paired machine shows status without opening a self-viewer; remote Local offers Watch, and Take control requires input capability ([Computer](../computer/product.md)).

## Groups

- **Roster & views** ([Group](../messaging/group/product.md)): Readable private and all public Groups list below Chats with per-Group local views (`Stream` default, `Threads`, `Canvas`). At `>= 1280` CSS pixels, new top-level Messages open their Thread right-side and Canvas opens beside Stream/Threads; at `<= 900` CSS pixels both push with Back.
- **Collaboration**: Canvas saves guard revision conflicts without silent overwrite; mentions send resolved ids, and replying to a Bot addresses it by default. Handoffs name source, target, and chain step, and `Post` or `Manage` MAY promote a Root onto a Board.
- **Group actions & roles**: Header offers Mute, private Leave, and owner Delete. `Read` members view Approval and Question Cards without answer controls.

## Boards

- **Standalone Boards** ([Board](../board/product.md)): Roster lists readable active Boards (with Archived toggle) and **All Tasks**. Users create solo or shared Boards from the New menu or via Space management without creating a Group first.
- **Views & lifecycle**: Opens on `Tasks` beside `Canvas` and `Outputs`; selecting a Task opens `ThreadView`, with local tag and assignee filters. Board Owner or `Manage` shares, updates claimants, archives, and restores; archived Boards stay readable from Archived and Search.

## Automations and Pages

- **Automations** ([Automation](../bot/automation/product.md)): Roster surface groups readable Automations by Bot; creators and Bot owners get Pause/Resume and Run now, and Open Bot opens the Bot's Chat.
- **Pages** ([Library](../library/product.md)): Page Cards show title, current version, and **New updates available** when newer; unreadable Cards render text-only **Private page** without fetching HTML. The viewer renders current HTML in a sandboxed iframe, restores scroll on Back, preserves `PageAccess::Group` or `Board` when Share saves unchanged, and clears title and HTML on lost access.

## Bots

- **New Bot**: Wide dialog or `<= 900` CSS pixel bottom sheet with shared picture editor (`dice` default, `grokbot`, `cat_ears`, `cat_coats`, `pixel_guild`; remembers series; Roll again/Shuffle; pose persists). Lists online owned Local/SSH Computers (Default Computer fallback) and opens the new Chat ([Bot](../bot/product.md)).
- **Delete Bot** (owner only): Confirmation focuses Cancel and lists removed data and impacts; wide screens open Primary Bot, phones return to roster, and Group/Board Messages keep a deleted-Bot marker.
- **Details panel** (six tabs plus Automations when supported; keyboard-navigable):
  - **Activity tab**: Current Run, Recent runs (when enabled), and 3-window Usage (`All retained`, `7d`, `30d`) with `Coverage since`.
  - **Computer tab**: Home Computer move, Local folder grants and confirmed full access (omitted for SSH), and Hosted reset. **Granted computers** lets the owner add or revoke owned Local or SSH Computers (never Hosted).
  - **Vault tab**: **Choose an existing entry** picker + **Add**, **Granted access** list with inline-confirmed **Revoke**, and read-only **All Bots** hint pointing to Settings → Vault. Reloads on conflict, tracks live updates, and excludes one-Run grants.
  - **Info tab**: Name, Change picture, owner, instructions, Model/thinking (paused/no-tools unpickable; non-owners see no unavailable mark), Primary, and **Manage your Bots, Groups & Boards**. Also shows Access (Local/SSH risk note), Skills, MCP, and read-only WeChat target row linking to Channels.
  - **Rules & memory tab**: Approval rules across Local, Hosted (Ask), SSH (Allow), Skills, and MCP (naming granted Computer when applicable). Lists scope-grouped Memory entries with owner metadata-only view of unreadable entries and an `owner`/`user` add form ([Memory](../bot/memory/product.md)).
  - **Library & Automations tabs**: Library offers filters, pins, and time groups without upload, search, edit, or old versions ([Library](../library/product.md)). Automations lists 20 recent Firings (`started`, `skipped`, `checked`) with Pause/Resume, Run now, Delete, and Chat Edit link.

## Plugins

Unified view (legacy Integrations/Skills routes redirect here) owned by [Plugin](../plugin/product.md) for role rules.

- **Entry & layout**: Roster opens Plugins as a modal over the Chat; **Expand** docks it beside the roster and **Collapse** returns it, both keeping the current step. At 900 CSS pixels and narrower it fills the screen.
- **Discover**: Lists the built-in official index before external indexes in a continuous directory; built-in installs directly, while an external source confirms after preview. Search covers names, descriptions, keywords, and categories; chips that do not fit fold into **More**.
- **Added & Manual add**: An Added summary follows Discover with connection state, the Bots using each entry, **Sign in**, and **Manage**; a failed detail read keeps it and offers **Try again**. Added adds search and a Bot filter, and Manual add limits repository/URL installs to Admins.
- **Connect, enable & details**: Prompts MCP auth only when required; one owned Bot auto-enables with Undo, multiple show per-Bot switches. Homepages allow HTTP(S) only, secrets never display, Update activates only on newer same-source parseable versions, and Remove confirms affected Bots and credentials.

## Settings

Modal (`role="dialog"`, `aria-modal`, focus trap, opens on Close, restores focus). Wide screens remember last section (default Preferences); narrow sheets open on the section list.

| Group | Section | Scope and visibility | Who changes it |
| --- | --- | --- | --- |
| Personal | [Preferences](#preferences) | Language, Appearance, Sending, Approvals, Run details | Signed-in User |
| Personal | Usage | Spend, cache savings, tokens, Runs, Hosted Compute ([Billing](../billing/product.md)) | Read-only |
| Personal | Notifications | Space-wide Mute, device Web Push (explains unsupported shells) | Signed-in User |
| Personal | [Channels](#channels) | WeChat (ClawBot) connection, target Bot, sync mode, proactive window | Signed-in User |
| Personal | [Vault](#vault) | Vault entries, templates, search, filters, drawers, read-only MCP rows | Entry owner |
| Personal | [Computers](#personal-and-space-computers) | Default Computer (Wake/Stop only), owned Hosted, Local, and SSH Computers | Computer owner |
| Personal | [Account](#account) | Identity, security (inline SingleOrigin, root link Subdomain), Connect phone, `/device` | Signed-in User |
| Space | General | Space name, First Bot, Automation pause, Personal Providers | Space Owner (name); Admin (policies) |
| Space | [Models](#models) | Deployment Models, Space/Personal Providers, default Model, Catalog | Admin; User (Personal) |
| Space | Usage & Limits | Admin only: Space spend, credit, Member quotas, Space Computers | Space Owner; Admin (Members) |
| Space | [Space Computers](#personal-and-space-computers) | Admin only (when Hosted enabled/present): quotas, rate, Stop inventory | Admin |
| Space | Members | Roles, removal, read-only Authenticator state, Admin Invitations block | Owner; Admin (remove/invites) |

- **Local visibility**: Loopback-only single-Member Local Spaces hide **Members**; single-Member Local Spaces hide First Bot, Personal Providers, and multi-Member quotas. Local omits Operator badges, `/admin`, email change, and Hosted Compute credit/rate/cost (runtime only); legacy `invitations` opens Members or Preferences.
- **Hosted admin placement**: Registration mode and Operator Authenticator resets live in `/admin`, not Space Settings; Hosted Operators see a quiet **Admin Console** link in the Settings footer and roster menu.
- **Confirmation & read resilience**: High-risk actions arm inline (Escape or section switch disarms; refusal stays armed; no history step). Failed reads keep prior rows, drafts, and confirmations; busy controls say `Working`, `CommandSnippet` stays unlocalized, and only idempotent commands retry on reconnect.
- **Billing chrome**: Dismissible Chat-header banner warns on low/spent balance, pause, suspension, or Computer owner limit. Unpriced totals display `Unknown` or a `+` suffix.

### Preferences

- **Browser-local**: Appearance (`System` default, `Light`, `Dark`, pre-paint, passed to embedded Cards) and Run details (off default) stay local to the browser origin.
- **Synced**: Sending (`Steer` default, `Queue`) and Approvals (`Standard` default, `Minimal prompts`, `Auto review`) sync across all clients ([Approvals](../bot/approvals/product.md)).

### Channels

- **WeChat states**: Shows `Not connected` (WeChat 8.0.70+ ClawBot steps), `Scanning` (QR, save PNG, cancel, refresh), or `Unavailable` (keeps nav entry, no connect) ([Chat channel](../channel/product.md)). `Connected` manages target Bot, `smart` (default) or WeChat-only sync, proactive window, and inline-confirmed disconnect.
- **Health**: Healthy connections show green connected even when the 24-hour window is closed, prompting an initial message before first contact and noting sleep after 24 hours. Re-scan and paused states omit the window line.

### Vault

- **Creation & templates**: **Add credential** opens a right-side drawer for API key, SSH key, Website login, Database, or Custom schemas ([Vault](../vault/product.md)). Bots default to all, chosen, or none, and the empty state offers clickable template rows.
- **Search & filters**: Search matches label, name, hint, and readable values (never secrets). **Filters** expands Type, Bot, and Needs attention (badge count excludes search; narrowed lists show match count and **Clear filters**).
- **Rows & MCP**: Hairline rows expand in place; `…` opens Edit, Replace value (blank optional keeps stored value unless clear is checked), and inline-confirmed Remove by unique name. Read-only **MCP credentials** link to Plugins.

### Account

- **Security placement**: Inline in SingleOrigin (loopback-only Local hides Passkeys, Authenticator, external sign-in, and password change until Remote Access is enabled); linked to root `/account` in Subdomain. Passkey removal notes ended Sessions, Authenticator shows secret once, Session revocation closes sockets, password/email changes end other Sessions, and Local hides email change.
- **Connect phone**: Shown when `connect_enabled` is true; opens QR and typed-code dialog. Local Spaces without external origin note remote access is off and name `neha serve --domain <host>` and desktop app.
- **Terminal `/device`**: Centered page offering one-press **Allow** and **Decline** with no initial focus on **Allow**; `Escape` MUST NOT decline. Replaces `/device?code=` with `/device` after decision.

### Models

- **Workbench & default**: `Space` / `My models` switch shows only when Personal Providers can exist or exist ([Model](../model/product.md)). Space default Model opens a searchable picker locking tools on; Catalog footer offers Admin refresh and [usage guide](../../docs/usage.md).
- **Provider cards & edits**: Offer **All**/**Enabled** filters, batch **Enable all** and **Keep only default**, and atomic Edit (endpoint plus key). Sparse Model configuration sends `model_set`/`model_reset`, and `Restore defaults` keeps the pause switch.
- **Provider connection**: Shared with [First run](#first-run), offering catalog `/models` preview with collapsed **Choose Models** (`enabled_models`) and custom **Test connection** (adoptable `/v1` hint). Metadata inheritance requires an explicit vendor (never URL-sniffed); failed drafts stay and saved keys never redisplay.

### Personal and Space Computers

- **Hosted & Local Computers**: Personal lists Default (worker-backed, Wake/Stop) and Hosted Computers (create within quota, rename, shared toggle, Wake/Stop, reset, empty delete). Local rows show pairing `CommandSnippet`, revoke, and reported Permissions.
- **SSH Computers & Grants**: SSH form sits on every Space as an advanced entry, confirming host fingerprint before credentials (rename, shared, delete when unused). Owners grant/revoke owned Local or SSH Computers for Bots there (never Hosted).
- **Space Computers**: Admin-only quotas, effective Hosted rate (omitted in Local Deployments), and read-only Hosted inventory with confirmed Stop (disabled on always-on Spaces).

## Language, view states, and Accessibility

- **Locale**: Supports `en-US` and `zh-CN` (browser-local, follows browser language initially). Entry pages and first-run carry the switch, workspaces place it in Preferences, code/commands/serialized values stay English, and times use 24-hour clocks.
- **View states & reconnect**: Surfaces distinguish loading, empty, ready, and failed. Brief disconnects stay silent for 3 seconds before a non-blocking, non-focusing reconnect notice.
- **Accessibility**: Controls carry accessible names and visible focus, waits expose non-color status, progress bars pair with text, and narrow controls meet [design-system.md](design-system.md) targets.

## Gaps

- Remote keyboard/mouse control requires worker-backed Hosted Computers; Windows and macOS Local viewing still needs physical-machine verification across lock and permission changes.
- Local Computer rows lack per-permission Check again and Open system settings controls.
- Composed text (IME) input does not reach controlled Screens; panels ignore keys during composition.
- Installed launch screens use the manifest's single light background before stored theme scripts run.
- Browser-local preference changes do not repaint already-open tabs until they reopen.
- Your Spaces opens no Space automatically; Accounts choose Open per Space.
- Users cannot hide Bots from the roster.
- Group member sheets open no Bot details panel.
- Standalone Boards (Board-owned Canvas, Outputs, Grants, Archive) are unimplemented in the client; only Group-attached Boards render.
