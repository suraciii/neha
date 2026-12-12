# Client

[product.md](product.md) states what the web client shows. This document states boundaries between the Space, Control Plane, and browser client; [design-system.md](design-system.md) owns visuals, [desktop/design.md](desktop/design.md) and [android/design.md](android/design.md) own native shells, and [release.md](../../eng/release.md) owns releases.

## Authority

Owned by client. The Control Plane or Space serves the web client; the Command surface ([Space](../space/design.md)) carries Space actions except HTTP File transfers, and Account operations use Control Plane HTTP routes.

## Laws

1. Browser clients MUST reach a Space through its canonical origin. Subdomain Spaces exchange root `/__auth` codes for host-only credentials; SingleOrigin shares one `HttpOnly`, `SameSite=Strict` Host Session cookie.
2. The Space MUST serve client files only from the configured client directory (never overlapping Space home) and File bytes only from the File store.
3. Same-origin browser requests authenticate via session cookie; foreign origins MUST present a Bearer token, and browser clients MUST NOT send `Authorization` headers.
4. The client holds no second copy of the Record; all persistent Space state comes from the Space's Record and projections.
5. Untrusted HTML and Bot Markdown MUST NOT enter the client DOM via `innerHTML` or `srcdoc`.

## Serving, origins, and build identity

- **Client directory**: Serves built assets from `--ui` or `NEHA_UI_DIR`, else searches `ui/dist`, `<executable-dir>/ui`, and `<prefix>/share/neha/ui`. A missing or escaping entry point, or any overlap with Space home, fails startup.
- **Local & Hosted origins**: Local Spaces listen on `127.0.0.1` serving a home-stable `*.localhost` hostname plus an optional external HTTPS origin via TLS proxy ([Space](../space/design.md)). Hosted Deployments (`SingleOrigin` or `Subdomain`) sit behind a TLS proxy (`NEHA_PUBLIC_URL`, `--domain`, or `NEHA_DOMAIN`) preserving `Host` and `Origin`; without a public origin, browsers use local `http` matching host and scheme.
- **Entry routes & caching**: Unknown paths return `index.html` for Space and SingleOrigin pages, except Hosted SingleOrigin `/admin` and multi-Space roots which return `host.html` (sharing auth and Account security components). The build includes desktop local views; content-named assets cache immutably while HTML shells stay fresh.
- **Build identity**: `index.html` carries `neha-build` (version plus digest of entry point and built files), reported optionally in WebSocket hello and protocol rejections. Protocol refusals are terminal: no commands, reconnects, or refused-session probes.
- **Shell & service worker**: `/api/shell` bypasses the service worker for verified recovery reloads (restoring query routes), while normal navigations refresh cached shells in background. The Space service worker MUST NOT serve or cache server-owned pages (`/host.html`, `/admin`, `/device`, `/login`, `/connect`, or Control Plane routes) through the Space `/` shell cache.

## Settings discovery

Every client reads `GET /api/host/config` for Control Plane capabilities and unauthenticated `GET /api/space/bootstrap` on Space origins, and MUST NOT infer them from hostname, Space count, or `space_settings`:

| Field | Contract |
| --- | --- |
| `initialized` | Whether first-Account setup has completed |
| `ux_mode` / `address_mode` | `single` or `multi`; `single_origin` or `subdomain` |
| `require_email` / `email_delivery` | Whether Hosted email is required; whether verification and reset codes can send |
| `initial_credit_enabled` | Whether configured one-time initial credit is nonzero |
| `passkey_enabled` / `password_login` | Whether auth origin supports passkeys; whether password sign-in is offered |
| `external_providers` | Ordered external identity providers (`id`, `kind`, `display_name`); empty on Local |
| `default_space_id` / `space_name` | Default Space id (`null` if none) and readable name when present |
| `root_origin` / `external_origin` | Control Plane auth origin reached; optional Local external HTTPS origin (never Hosted) |
| `deployment_mode` / `connect_enabled` | `local`, `standalone`, or `cluster` (absent = Hosted); whether `/connect` has a stable origin |

- **Wire hygiene**: `GET /api/host/config` omits retired duplicates (`email_verification`, `origin`, `mode`) and echoes reached `root_origin` (shared links use `external_origin`). Remote answers MUST NOT leak `NEHA_TRUSTED_PROXIES`, listener ports, host paths, or tunnel details.
- **Space bootstrap**: `GET /api/space/bootstrap` answers unauthenticated with `Cache-Control: no-store` carrying ONLY `ux_mode`, `address_mode`, `deployment_mode`, `root_origin`, and optional `allow_private_endpoints` (emitted as `false` when disallowed). It MUST NOT carry `space_id`, `space_name`, or Account or Member data.
- **Placement & directory name**: Navigation and Account security placement derive from `ux_mode` and `address_mode` (Subdomain renders Account security only at `root_origin`; Local hides email change). Signed-in Users read `space_settings` for Space policies and directory name, falling back to `null` (host label) on refusal.
- **Cross-origin navigation**: A Subdomain Space reads no other Space's name or list. It MAY navigate to `root_origin` ONLY for **Your Spaces**, root `/login` naming this Space, or a validated pasted invitation.
- **Invitation validator**: One validator checks pasted links in Space menu and Your Spaces, accepting only `root_origin` `http(s)` URLs on `/space-invite` or `/invite` with a nonempty fragment token. Relative paths complete with `root_origin`; queries, foreign origins, or unknown paths refuse inline, and clients never navigate to foreign origins.

## Browser connect

- **Sign-in page**: `/connect` is server-owned (bypassed by service worker), names the Space (`space_name`, then `domain`, else `Neha`), posts `POST /api/host/connect/start` (with optional `pair`), and polls `POST /api/host/connect/{device}/poll`. It MUST NOT create, read, store, or log a Session token, relying solely on the `HttpOnly` cookie and JSON status.
- **Settings approval**: Settings calls `POST /api/host/connect/pair` and polls `GET /api/host/connect/pair/{nonce}`, approving or denying via `/api/host/devices/{preview,approve,deny}`.

## Connection, projections, and client-local state

- **Command WebSocket**: One WebSocket loads the view and follows the Record from a cursor, resuming on reconnect or taking a fresh snapshot if expired. Model replies never stream; working state derives from Record Events and command results.
- **Subagent projections**: Status reads from `ChatView.background`, `ThreadSummary.background`, and `ApprovalView.subagent_title`, ignoring unknown fields. Clients never create or steer Subagents and MAY inspect or stop them via `subagent_list`, `subagent_show`, and `subagent_stop`.
- **Client-local preferences**: Local state sends no command and writes no Record. Covers Library pins (Account + Bot), Group view (`Stream`, `Threads`, `Canvas`; default `Stream`, Space + Group), Appearance, Language, Run details toggle, per-Chat drafts, and dismissed Home Screen hint.

## Web Push and Active lease

- **Subscription lifecycle**: Installed browsers subscribe per device on opt-in (`userVisibleOnly` with Space VAPID public key) and re-post on later opens to resync. Enabling waits a bounded time for the service worker with retry; disabling removes the subscription; iOS/iPadOS MUST NOT prompt outside an installed Home Screen app.
- **Space storage & delivery**: The Space stores subscriptions with Account, registering Session, and encryption keys; the sealed VAPID private key MUST NOT rotate silently. Delivery verifies live Sessions, drops gone subscriptions, applies Mutes and Active leases, and omits progress ([Notification](../messaging/notification/product.md#what-starts-a-notification)).
- **Payload & Active lease**: Payloads name event kind, actor (Bot or `@` sender), and same-origin target URL with no token or work content; the service worker localizes only the body. Visible, focused, active desktop windows renew a sub-lifetime Active lease naming only the open Chat, Group, or Board (no Record write); the Space alone suppresses pushes ([Notification](../messaging/notification/product.md#desktop-activity)).

## Sandboxed Pages, Library, and Markdown

- **Sandboxed Pages**: Page Cards hold only Page id and version; clients read metadata on render, fetch HTML on open, and clear title and bytes on failure. HTML loads from its authorized route in `<iframe sandbox="allow-scripts">` (no same-origin, forms, popups, or top navigation) under a no-network, no-Space CSP.
- **Library & Outputs**: Bot Library reads Space-filtered `page_library`, and Board Outputs reads Board Pages and delivered Files. File rows link to authorized download routes without retaining bytes in client state.
- **Markdown parsing**: Bot Messages stay raw source in the Record; clients parse GFM via micromark mdast into an allowlist (raw HTML and images stay text; links follow external policy). Parsers bound text length, node count, and depth with literal fallback, MUST add at most 60 KB gzip to the built client, and exclude Search, roster previews, and notifications.

## Assets and fault isolation

- **Entry bundling & CSS layers**: Each entry (`index.html`, `host.html`, `desktop.html`, `spaces.html`) imports one shared base layer before rendered surface stylesheets and dynamically loads heavy surfaces like the live Screen viewer. Stylesheet precedence MUST follow one layer sequence (`reset`, `tokens`, `primitives`, `shell`, `pages`, `overrides`).
- **Static & sprite checks**: Stylesheets MUST NOT reference undefined custom properties, static checks enforce [design-system.md](design-system.md) floors, and icon names MUST match `ui/public/sprite.svg` at compile time and in tests.
- **Error boundaries**: Top-level route surfaces and modal dialogs (including Settings) MUST wrap in rendering error boundaries displaying inline recovery without halting the shell.
