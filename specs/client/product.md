# Client

The Space-served web app reached over HTTP and one WebSocket. [design.md](design.md) owns technical boundaries, [design-system.md](design-system.md) owns visual rules, and [desktop/product.md](desktop/product.md) and [android/product.md](android/product.md) own native shells.

## Authority

Owned by client. Reaches a Space via the Command surface ([Space](../space/design.md)) and presents Space and Control Plane capabilities without duplicating domain rules.

## Laws

1. The Space serves the browser client from its own origin.
2. Session tokens live only in `HttpOnly` cookies and MUST NOT enter JavaScript state, local storage, or URLs.
3. Only Chats, Groups, Boards, and Bots the signed-in User can read appear.
4. A browser client reaches one Space at a time; multi-Space Deployments also serve Control Plane views at the root origin.

## Deployment entry

- **Origins**: `SingleOrigin` serves Control Plane and Space on one origin without `/__auth` or **Your Spaces** (Hosted adds `/admin`). `Subdomain` serves sign-in, **Your Spaces**, Account security, and `/admin` at root, redirecting signed-out Spaces via `/login` and `/__auth`, stopping on error.
- **Sign-in & devices**: Sign-in and fragment-secret invitations follow [Identity](../identity/product.md); narrow sign-in hides decorative Bot art from assistive technology and pauses it under reduced motion. `/connect` stays signed-out and hints install on phones; `/device` MUST NOT focus **Allow**, `Escape` MUST NOT decline, and the query clears after decision.
- **Your Spaces & `/admin`**: Space actions follow [Space](../space/product.md) and [Identity](../identity/product.md); `503 cleanup_pending` on Leave or removal succeeds without restoring the row. Hosted Operators use `/admin` (Local has none), blocking self/Operator disable and self Authenticator reset.
- **Chip & title**: The Space chip names the Space (directory name, host fallback; Local keeps host); titles read `{name} — Neha` or `({n}) {name} — Neha`.

## First run

- **Trigger & onboarding**: Opens only after initial reads succeed with no default Model; read errors offer retry, never mimic empty Spaces, and keep prior lists. With First Bot on, Neha's Chat opens over a locked composer (even on phones) until a Provider connects; Members MAY connect a Personal Provider privately.
- **Fallback**: Standalone setup opens only without First Bot or Conversations. Unavailable Models keep history readable over a locked composer.

## Shell, keyboard, and web app

- **Responsive shell & PWA**: Wide viewports pair roster and main; narrow shows one surface with Back and full-screen Settings, and compact phones fold `+` into the composer ([design-system.md](design-system.md)). Standalone installs honor safe areas, keyboard-aware composer, Back unwinding (overlays before Chat), and an offline retry shell with no Record.
- **Push & Mutes**: Web Push is opt-in (Home Screen required on iOS/iPadOS) with content-free notices opening the source destination ([Notification](../messaging/notification/product.md#what-starts-a-notification)). Mutes sync without clearing unread or waiting; active desktop windows renew an [Active lease](../messaging/notification/product.md#desktop-activity).
- **Updates & refusal**: Compatible builds stay silent until next open; only a user-triggered missing import reloads once per 10s when reachable (speculative warm-ups MUST NOT reload). Recovery reloads verify reachability outside the service worker, and refused protocols show a terminal reload view.

| Shortcut | Action |
| --- | --- |
| `Cmd/Ctrl+K` | Open Search (active in text inputs) |
| `Cmd/Ctrl+Alt+N` | Open New Bot |
| `Cmd/Ctrl+1–9` | Open Nth roster row's Chat |
| `Alt+↑` / `Alt+↓` | Previous or next Chat in roster order |
| `Escape` | Close topmost overlay and restore focus (active in text inputs) |

## The Chat list

- **Roster & attention**: Primary Bot pins first (wide default; phones restore history except first-run), then usable Bots by id, then disabled revoked Chats. Opening calibrates one attention list counting each actionable waiting Bot once ([Messaging](../messaging/product.md#waiting)).
- **State, menu & Search**: Waiting overrides working, else stripped-Markdown preview; local unread clears on open ([Messaging](../messaging/product.md#state)). Row menus open via right-click, `Shift+F10`, long press, or narrow trigger; Search covers readable content ([Messaging](../messaging/product.md#search)).

## A Chat

- **Timeline & Markdown**: Oldest-first stream with toggleable Compaction summaries and lazy `PNG`/`JPEG`/`WebP`/`GIF` previews (other Files download-only; [Messaging](../messaging/product.md#files)). Bot Messages render safe GFM (literal HTML/images, no remote loads, credential-free `https:` or loopback `http:` links); User Messages and Questions stay literal.
- **Runs & composer**: Stop ends Runs without answering Cards, Subagents expose per-Subagent Stop ([Subagent](../bot/subagent/product.md)), and folded Activity hides raw arguments (failures auto-expand). `Enter` sends (`Shift+Enter` newline); local drafts drop Files, refused sends restore text, and unconfirmed sends do not.
- **Cards**: Waiting Cards follow the Record without client expiry and stay in place; cross-boundary Approvals offer `Allow once` and `Deny` only ([Approvals](../bot/approvals/product.md)). Credential requests mask secrets with `multiline` upload ([Vault](../vault/product.md)); App Cards keep fullscreen state (`Escape` exits) and attach `app_context` only to the next Message ([Plugin](../plugin/product.md)).

### The Computer panel

- **Panel & grants**: Wide viewports add a collapsible Computer column (collapsing while Screen opens). Bots with Computer Grants expose a Home-or-granted selector while keeping Home preview and Screen ([Computer](../computer/product.md)).
- **Screen & Local**: Opens fitted inline wide and full-screen with Back narrow; zoom and pan send no remote input, concurrent claims fail, and IME is ignored. The paired Local machine omits self-viewing; remote Local offers Watch, and Take control needs input capability.

## Groups

Owned by [Group](../messaging/group/product.md). Readable Groups list below Chats with local views (`Stream`, `Threads`, `Canvas`); wide viewports split Threads and Canvas while narrow pushes with Back. Canvas guards revisions, Bot replies address that Bot, and `Read` members see Cards without controls.

## Boards

Owned by [Board](../board/product.md). Active Boards (with Archived toggle) and **All Tasks** list in the roster, opening `Tasks` beside `Canvas` and `Outputs` with local filters. Selecting a Task opens its Thread; archived Boards stay readable from Archived and Search.

## Automations and Pages

- **Automations** ([Automation](../bot/automation/product.md)): Groups readable Automations by Bot with authorized pause, resume, run-now, and Chat links.
- **Pages** ([Library](../library/product.md)): Unreadable Page Cards MUST render a text-only private placeholder without fetching HTML. The sandboxed viewer restores scroll on Back, keeps Group or Board access on unchanged Share, and clears title and HTML on lost access.

## Bots

Owned by [Bot](../bot/product.md), [Memory](../bot/memory/product.md), [Approvals](../bot/approvals/product.md), [Library](../library/product.md), [Vault](../vault/product.md), and [Computer](../computer/product.md).

- **Create & delete**: New Bot uses a dialog (narrow bottom sheet) with the avatar editor and online owned Local/SSH Computers (Default Computer fallback). Deletion focuses Cancel, lists impacts, opens Primary Bot wide (roster narrow), and leaves deleted-Bot markers in Groups and Boards.
- **Details panel**: Keyboard-navigable tabs delegate to owning specs. Vault omits one-Run grants, Rules & memory shows owner-only metadata for unreadable Memory, and Library omits upload, edit, and old versions.

## Plugins

Owned by [Plugin](../plugin/product.md); legacy Integrations and Skills routes redirect here. Roster opens Plugins over Chat with Expand/Collapse docking. Discover lists the official index before external indexes (external installs confirm after preview), followed by Added (retaining failed reads with retry) and Admin-only Manual add.

## Settings

Modal (`role="dialog"`, `aria-modal`, focus trap, opens on Close, restores focus); wide viewports remember the last section (default Preferences) and narrow sheets open on the list.

- **Personal & Account**: Preferences keeps Appearance (pre-paint) and Run details local while syncing Sending and Approvals ([Approvals](../bot/approvals/product.md)); other sections delegate to [Billing](../billing/product.md), [Notification](../messaging/notification/product.md), [Chat channel](../channel/product.md), [Vault](#vault), [Computer](../computer/product.md), and [Identity](../identity/product.md). Account security is inline in SingleOrigin and links to root `/account` in Subdomain (loopback Local hides remote security and email change); SSH confirms host fingerprint before credentials.
- **Space sections**: Delegate to [Space](../space/product.md), [Identity](../identity/product.md), [Model](../model/product.md), [Billing](../billing/product.md), and [Computer](../computer/product.md). Single-Member loopback Local hides Members and multi-Member policies, and Local omits Operator badges and Hosted Compute cost or rate.
- **Models & resilience**: Provider setup inherits metadata only from explicit vendors and never redisplays keys; Chat banners warn on billing limits (`Unknown` or `+` when unpriced). High-risk actions arm inline on Cancel (`Escape` or section switch disarms; refusal stays armed), failed reads keep prior state, and only idempotent commands retry.

### Vault

Owned by [Vault](../vault/product.md). Vault settings filter entries by group, search (metadata and non-secret values only), and Bot scope; new entries grant no Bot. Unreadable entries show an attention marker while keeping non-secret fields for repair, and MCP credentials stay read-only.

## Language, view states, and Accessibility

- **Locale & states**: Supports `en-US` and `zh-CN` (local, browser-detected) with 24-hour clocks and English code, commands, and serialized values. Surfaces distinguish loading, empty, ready, and failed; disconnects stay silent 3 seconds before a non-focusing notice.
- **Accessibility**: Controls carry accessible names and focus, waits expose non-color status, progress bars pair with text, and targets meet [design-system.md](design-system.md) floors.

## Gaps

- Remote keyboard/mouse control requires worker-backed Hosted Computers; Windows and macOS Local viewing still needs physical-machine verification across lock and permission changes.
- Local Computer rows lack per-permission Check again and Open system settings controls.
- Composed text (IME) input does not reach controlled Screens; panels ignore keys during composition.
- Installed launch screens use the manifest's single light background before stored theme scripts run.
- Browser-local preference changes do not repaint already-open tabs until they reopen.
- Your Spaces opens no Space automatically; Accounts choose Open per Space.
- Users cannot hide Bots from the roster.
- Group member sheets open no Bot details panel.
- The client has no standalone Board view yet (Board-owned Canvas, Outputs, Grants, Archive); the CLI and backend already support them.
